// Standalone Linux A/B load fixture. No production panel or proxy settings.
package main

import (
	"bufio"
	"bytes"
	"encoding/binary"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"net"
	"os"
	"sort"
	"sync"
	"sync/atomic"
	"time"
)

const block = 4 * 1024 * 1024

var pattern = func() []byte {
	p := make([]byte, 65536)
	for i := range p {
		p[i] = byte(i*31 + 17)
	}
	return p
}()
var input = bufio.NewReader(os.Stdin)

func emit(v any) {
	if err := json.NewEncoder(os.Stdout).Encode(v); err != nil {
		panic(err)
	}
}
func exact(c net.Conn, n int) ([]byte, error) {
	b := make([]byte, n)
	_, e := io.ReadFull(c, b)
	return b, e
}
func write(c net.Conn, b []byte) error {
	for len(b) > 0 {
		n, e := c.Write(b)
		if e != nil {
			return e
		}
		if n == 0 {
			return io.ErrNoProgress
		}
		b = b[n:]
	}
	return nil
}
func payload(c net.Conn, n int, send bool) error {
	b := make([]byte, len(pattern))
	for n > 0 {
		k := len(pattern)
		if n < k {
			k = n
		}
		if send {
			if e := write(c, pattern[:k]); e != nil {
				return e
			}
		} else {
			if _, e := io.ReadFull(c, b[:k]); e != nil {
				return e
			}
			if !bytes.Equal(b[:k], pattern[:k]) {
				return fmt.Errorf("payload_mismatch")
			}
		}
		n -= k
	}
	return nil
}
func target(c net.Conn) {
	defer c.Close()
	for {
		c.SetDeadline(time.Now().Add(15 * time.Second))
		h, e := exact(c, 5)
		if e != nil {
			return
		}
		n := int(binary.BigEndian.Uint32(h[1:]))
		if n > block {
			return
		}
		switch h[0] {
		case 'P':
			b, e := exact(c, n)
			if e != nil {
				return
			}
			if write(c, b) != nil {
				return
			}
		case 'U':
			if payload(c, n, false) != nil {
				return
			}
			if write(c, []byte{1}) != nil {
				return
			}
		case 'D':
			if payload(c, n, true) != nil {
				return
			}
		default:
			return
		}
	}
}
func connect(socks, targetAddr string) (net.Conn, error) {
	addr := socks
	if addr == "" {
		addr = targetAddr
	}
	c, e := net.DialTimeout("tcp4", addr, 5*time.Second)
	if e != nil {
		return nil, e
	}
	c.SetDeadline(time.Now().Add(10 * time.Second))
	if socks == "" {
		return c, nil
	}
	fail := func(e error) (net.Conn, error) { c.Close(); return nil, e }
	if e = write(c, []byte{5, 1, 0}); e != nil {
		return fail(e)
	}
	b, e := exact(c, 2)
	if e != nil {
		return fail(e)
	}
	if !bytes.Equal(b, []byte{5, 0}) {
		return fail(fmt.Errorf("socks_method"))
	}
	a, e := net.ResolveTCPAddr("tcp4", targetAddr)
	if e != nil {
		return fail(e)
	}
	req := append([]byte{5, 1, 0, 1}, a.IP.To4()...)
	req = binary.BigEndian.AppendUint16(req, uint16(a.Port))
	if e = write(c, req); e != nil {
		return fail(e)
	}
	b, e = exact(c, 4)
	if e != nil {
		return fail(e)
	}
	if b[0] != 5 || b[1] != 0 {
		return fail(fmt.Errorf("socks_reply"))
	}
	var n int
	switch b[3] {
	case 1:
		n = 4
	case 4:
		n = 16
	case 3:
		b, e = exact(c, 1)
		if e != nil {
			return fail(e)
		}
		n = int(b[0])
	default:
		return fail(fmt.Errorf("socks_address"))
	}
	_, e = exact(c, n+2)
	if e != nil {
		return fail(e)
	}
	return c, nil
}
func ping(c net.Conn) error {
	c.SetDeadline(time.Now().Add(5 * time.Second))
	b := append([]byte{'P', 0, 0, 0, 32}, pattern[:32]...)
	if e := write(c, b); e != nil {
		return e
	}
	r, e := exact(c, 32)
	if e != nil {
		return e
	}
	if !bytes.Equal(r, pattern[:32]) {
		return fmt.Errorf("ping_mismatch")
	}
	return nil
}
func percentiles(a []float64) map[string]any {
	sort.Float64s(a)
	r := map[string]any{"count": len(a), "samples_ms": a}
	if len(a) > 0 {
		r["p50_ms"] = a[(len(a)-1)*50/100]
		r["p95_ms"] = a[(len(a)-1)*95/100]
		r["max_ms"] = a[len(a)-1]
	}
	return r
}
func latency(socks, targetAddr string, n int) map[string]any {
	a := []float64{}
	fails := 0
	for i := 0; i < n; i++ {
		s := time.Now()
		c, e := connect(socks, targetAddr)
		if e == nil {
			e = ping(c)
		}
		ms := float64(time.Since(s).Nanoseconds()) / 1e6
		if c != nil {
			c.Close()
		}
		if e != nil {
			fails++
		} else {
			a = append(a, ms)
		}
	}
	r := percentiles(a)
	r["attempts"] = n
	r["failures"] = fails
	return r
}
func phase(socks, targetAddr, dir string, duration time.Duration, workers int, syncStart bool) map[string]any {
	conns := make([]net.Conn, workers)
	for i := range conns {
		c, e := connect(socks, targetAddr)
		if e != nil {
			panic(e)
		}
		if e = ping(c); e != nil {
			panic(e)
		}
		conns[i] = c
	}
	if syncStart {
		emit(map[string]any{"event": "start", "direction": dir})
		if _, e := input.ReadString('\n'); e != nil {
			panic(e)
		}
	}
	start := time.Now()
	deadline := start.Add(duration)
	var good, attempts, failed atomic.Int64
	var connections atomic.Int64
	connections.Store(int64(workers))
	var wg sync.WaitGroup
	lat := []float64{}
	latfail := 0
	latn := 0
	done := make(chan struct{})
	latdone := make(chan struct{})
	go func() {
		defer close(latdone)
		for time.Now().Before(deadline) {
			s := time.Now()
			c, e := connect(socks, targetAddr)
			if e == nil {
				e = ping(c)
			}
			ms := float64(time.Since(s).Nanoseconds()) / 1e6
			if c != nil {
				c.Close()
			}
			latn++
			if e != nil {
				latfail++
			} else {
				lat = append(lat, ms)
			}
			select {
			case <-done:
				return
			case <-time.After(250 * time.Millisecond):
			}
		}
	}()
	for _, c := range conns {
		wg.Add(1)
		go func(c net.Conn) {
			defer wg.Done()
			defer func() {
				if c != nil {
					c.Close()
				}
			}()
			h := []byte{dir[0], 0, 0, 0, 0}
			binary.BigEndian.PutUint32(h[1:], block)
			blocks := 0
			for time.Now().Before(deadline) {
				attempts.Add(1)
				if blocks == 8 {
					c.Close()
					var e error
					c, e = connect(socks, targetAddr)
					if e != nil {
						failed.Add(1)
						return
					}
					connections.Add(1)
					blocks = 0
				}
				c.SetDeadline(time.Now().Add(15 * time.Second))
				e := write(c, h)
				if e == nil {
					e = payload(c, block, dir == "U")
				}
				if e == nil && dir == "U" {
					var b []byte
					b, e = exact(c, 1)
					if e == nil && !bytes.Equal(b, []byte{1}) {
						e = fmt.Errorf("upload_ack")
					}
				}
				if e != nil {
					failed.Add(1)
					return
				}
				good.Add(block)
				blocks++
			}
		}(c)
	}
	wg.Wait()
	elapsed := time.Since(start).Seconds()
	close(done)
	if syncStart {
		emit(map[string]any{"event": "measurement_end", "direction": dir})
		if _, e := input.ReadString('\n'); e != nil {
			panic(e)
		}
	}
	<-latdone
	probeTail := time.Since(start).Seconds() - elapsed
	r := map[string]any{"event": "finish", "direction": dir, "elapsed_seconds": elapsed, "target_seconds": duration.Seconds(), "workers": workers, "verified_bytes": good.Load(), "mbps": float64(good.Load()) * 8 / elapsed / 1e6, "block_attempts": attempts.Load(), "block_failures": failed.Load(), "loaded_connect_first_echo_ms": percentiles(lat), "loaded_latency_attempts": latn, "loaded_latency_failures": latfail}
	r["connections"] = connections.Load()
	r["probe_collection_tail_seconds"] = probeTail
	r["valid"] = failed.Load() == 0 && latfail == 0 && good.Load() > 0
	return r
}
func main() {
	mode := flag.String("mode", "load", "")
	socks := flag.String("socks", "", "")
	addr := flag.String("target", "127.0.0.1:0", "")
	duration := flag.Duration("duration", 30*time.Second, "")
	workers := flag.Int("workers", 8, "")
	warm := flag.Duration("warm", 3*time.Second, "")
	flag.Parse()
	if *mode == "target" {
		l, e := net.Listen("tcp4", *addr)
		if e != nil {
			panic(e)
		}
		emit(map[string]any{"address": l.Addr().String()})
		for {
			c, e := l.Accept()
			if e != nil {
				return
			}
			go target(c)
		}
	}
	if *workers < 1 || *workers > 64 || *duration <= 0 || *duration > time.Minute {
		panic("invalid_workload")
	}
	for _, d := range []string{"U", "D"} {
		r := phase(*socks, *addr, d, *warm, *workers, false)
		r["event"] = "warmup"
		emit(r)
		if !r["valid"].(bool) {
			panic("warmup_invalid")
		}
	}
	emit(map[string]any{"event": "idle_latency", "connect_first_echo_ms": latency(*socks, *addr, 100)})
	for _, d := range []string{"U", "D"} {
		emit(phase(*socks, *addr, d, *duration, *workers, true))
		if _, e := input.ReadString('\n'); e != nil {
			panic(e)
		}
	}
}
