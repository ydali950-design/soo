//go:build linux

// Linux-only, standalone fixed-arrival companion to load.go. Build this file
// alone; run the existing load -mode target as its target. Example:
//
//	go build -trimpath -o paced tests/performance_ab/paced.go
//	./paced -socks 127.0.0.1:PORT -target 127.0.0.1:PORT -duration 30s
//
// Each U/D phase emits start, waits for a stdin newline, measures, emits
// measurement_end, waits for a newline, emits finish, then waits for a newline.
// Attach the existing Meter before acknowledging start; finish it on
// measurement_end. Unlike load.go, this tool has no target, warmup or idle mode.
// Setup and control waits are excluded. The scheduled arrival window, including
// deliberate pacing gaps, lasts the full requested duration. All fixed-count
// probe results are collected before measurement_end; their tail is explicit.
package main

import (
	"bytes"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net"
	"os"
	"os/signal"
	"sort"
	"strconv"
	"sync"
	"sync/atomic"
	"syscall"
	"time"
)

const (
	workers       = 8
	blocksPerSec  = 24
	blockBytes    = 256 * 1024
	rotateBlocks  = 128
	probeInterval = 250 * time.Millisecond
	requestLimit  = 5 * time.Second
	tailLimit     = 30 * time.Second
)

var pattern = func() []byte {
	p := make([]byte, 65536)
	for i := range p {
		p[i] = byte(i*31 + 17)
	}
	return p
}()

type reason string

func (r reason) Error() string { return string(r) }
func errorCode(err error) string {
	if err == nil {
		return ""
	}
	var r reason
	if errors.As(err, &r) {
		return string(r)
	}
	if errors.Is(err, context.Canceled) {
		return "cancelled"
	}
	if errors.Is(err, context.DeadlineExceeded) {
		return "deadline"
	}
	var n net.Error
	if errors.As(err, &n) && n.Timeout() {
		return "timeout"
	}
	return "io_error"
}
func writeAll(c net.Conn, b []byte) error {
	for len(b) > 0 {
		n, err := c.Write(b)
		if err != nil {
			return err
		}
		if n == 0 {
			return io.ErrNoProgress
		}
		b = b[n:]
	}
	return nil
}
func exact(c net.Conn, n int) ([]byte, error) {
	b := make([]byte, n)
	_, err := io.ReadFull(c, b)
	return b, err
}

// All sockets belong to a phase. Closing the pool interrupts blocked I/O and
// refuses late additions from a dial that raced with cancellation.
type sockets struct {
	mu     sync.Mutex
	all    map[net.Conn]struct{}
	closed bool
}

func (p *sockets) add(c net.Conn) bool {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.closed {
		c.Close()
		return false
	}
	p.all[c] = struct{}{}
	return true
}
func (p *sockets) drop(c net.Conn) {
	if c == nil {
		return
	}
	p.mu.Lock()
	delete(p.all, c)
	p.mu.Unlock()
	c.Close()
}
func (p *sockets) close() {
	p.mu.Lock()
	p.closed = true
	all := p.all
	p.all = make(map[net.Conn]struct{})
	p.mu.Unlock()
	for c := range all {
		c.Close()
	}
}
func boundedDeadline(ctx context.Context, span time.Duration) time.Time {
	until := time.Now().Add(span)
	if hard, ok := ctx.Deadline(); ok && hard.Before(until) {
		until = hard
	}
	return until
}
func connect(ctx context.Context, pool *sockets, socks, target string) (net.Conn, error) {
	address := socks
	if address == "" {
		address = target
	}
	c, err := (&net.Dialer{Timeout: requestLimit}).DialContext(ctx, "tcp4", address)
	if err != nil {
		return nil, err
	}
	if !pool.add(c) {
		return nil, context.Canceled
	}
	fail := func(err error) (net.Conn, error) { pool.drop(c); return nil, err }
	if err = c.SetDeadline(boundedDeadline(ctx, requestLimit)); err != nil {
		return fail(err)
	}
	if socks == "" {
		return c, nil
	}
	if err = writeAll(c, []byte{5, 1, 0}); err != nil {
		return fail(err)
	}
	b, err := exact(c, 2)
	if err != nil {
		return fail(err)
	}
	if !bytes.Equal(b, []byte{5, 0}) {
		return fail(reason("socks_method"))
	}
	a, err := net.ResolveTCPAddr("tcp4", target)
	if err != nil || a.IP.To4() == nil {
		return fail(reason("target_address"))
	}
	req := append([]byte{5, 1, 0, 1}, a.IP.To4()...)
	req = binary.BigEndian.AppendUint16(req, uint16(a.Port))
	if err = writeAll(c, req); err != nil {
		return fail(err)
	}
	b, err = exact(c, 4)
	if err != nil {
		return fail(err)
	}
	if b[0] != 5 || b[1] != 0 || b[2] != 0 {
		return fail(reason("socks_reply"))
	}
	n := 0
	switch b[3] {
	case 1:
		n = 4
	case 4:
		n = 16
	case 3:
		b, err = exact(c, 1)
		if err != nil {
			return fail(err)
		}
		n = int(b[0])
	default:
		return fail(reason("socks_address"))
	}
	if _, err = exact(c, n+2); err != nil {
		return fail(err)
	}
	return c, nil
}
func probePayload(kind byte, index int) []byte {
	b := append([]byte(nil), pattern[:32]...)
	b[0] = kind
	binary.BigEndian.PutUint64(b[1:9], uint64(index))
	return b
}
func sendProbe(c net.Conn, body []byte) error {
	return writeAll(c, append([]byte{'P', 0, 0, 0, 32}, body...))
}
func receiveProbe(c net.Conn, body []byte) error {
	b, err := exact(c, 32)
	if err == nil && !bytes.Equal(b, body) {
		return reason("ping_mismatch")
	}
	return err
}
func prime(ctx context.Context, c net.Conn) error {
	if err := c.SetDeadline(boundedDeadline(ctx, requestLimit)); err != nil {
		return err
	}
	body := probePayload('S', 0)
	if err := sendProbe(c, body); err != nil {
		return err
	}
	return receiveProbe(c, body)
}
func transfer(c net.Conn, direction byte, scratch []byte) error {
	header := []byte{direction, 0, 0, 0, 0}
	binary.BigEndian.PutUint32(header[1:], blockBytes)
	if err := writeAll(c, header); err != nil {
		return err
	}
	for n := 0; n < blockBytes; n += len(pattern) {
		if direction == 'U' {
			if err := writeAll(c, pattern); err != nil {
				return err
			}
		} else {
			if _, err := io.ReadFull(c, scratch); err != nil {
				return err
			}
			if !bytes.Equal(scratch, pattern) {
				return reason("payload_mismatch")
			}
		}
	}
	if direction == 'U' {
		ack, err := exact(c, 1)
		if err != nil {
			return err
		}
		if ack[0] != 1 {
			return reason("upload_ack")
		}
	}
	return nil
}
func waitUntil(ctx context.Context, due time.Time) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if delay := time.Until(due); delay > 0 {
		timer := time.NewTimer(delay)
		defer timer.Stop()
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-timer.C:
		}
	}
	return ctx.Err()
}

type sample struct {
	Index       int    `json:"index"`
	Worker      int    `json:"worker"`
	ScheduledNS int64  `json:"scheduled_ns"`
	StartedNS   int64  `json:"started_ns"`
	FinishedNS  int64  `json:"finished_ns"`
	Attempted   bool   `json:"attempted"`
	OK          bool   `json:"ok"`
	Error       string `json:"error,omitempty"`
}

func scheduled(index, worker int, at time.Duration) sample {
	return sample{Index: index, Worker: worker, ScheduledNS: int64(at), StartedNS: -1}
}
func complete(s *sample, start time.Time, err error) {
	s.FinishedNS = time.Since(start).Nanoseconds()
	s.OK = err == nil
	s.Error = errorCode(err)
}
func stats(values []float64) map[string]any {
	ordered := append([]float64(nil), values...)
	sort.Float64s(ordered)
	out := map[string]any{"count": len(values), "samples_ms": values}
	if len(ordered) != 0 {
		out["p50_ms"] = ordered[(len(ordered)-1)*50/100]
		out["p95_ms"] = ordered[(len(ordered)-1)*95/100]
		out["max_ms"] = ordered[len(ordered)-1]
	}
	return out
}
func summary(samples []sample, nominal time.Duration) map[string]any {
	service, completion, late := []float64{}, []float64{}, []float64{}
	failed, attempted, delayed, after := 0, 0, 0, 0
	for _, s := range samples {
		if !s.OK {
			failed++
		}
		if s.Attempted {
			attempted++
			lateness := float64(s.StartedNS-s.ScheduledNS) / 1e6
			late = append(late, lateness)
			if lateness > 1 {
				delayed++
			}
		}
		if s.FinishedNS > int64(nominal) {
			after++
		}
		if s.OK {
			service = append(service, float64(s.FinishedNS-s.StartedNS)/1e6)
			completion = append(completion, float64(s.FinishedNS-s.ScheduledNS)/1e6)
		}
	}
	return map[string]any{"scheduled": len(samples), "attempts": attempted,
		"failures": failed, "completed_after_nominal_end": after, "late_over_1ms": delayed,
		"service_ms": stats(service), "scheduled_completion_ms": stats(completion),
		"start_lateness_ms": stats(late), "samples": samples}
}

type controller struct{}

// Inherited blocking stdin pipes may not be registered with Go's netpoller.
// Read exactly the requested ACK, with bounded select calls: never pre-read a
// seventh line, and never depend on Close interrupting a goroutine's ReadString.
func (c *controller) ack(ctx context.Context) error {
	fd := int(os.Stdin.Fd())
	until := boundedDeadline(ctx, 30*time.Second)
	for count := 0; count < 1024; {
		if err := ctx.Err(); err != nil {
			return err
		}
		remaining := time.Until(until)
		if remaining <= 0 {
			return reason("control_timeout")
		}
		if remaining > 100*time.Millisecond {
			remaining = 100 * time.Millisecond
		}
		var readable syscall.FdSet
		if fd < 0 || fd >= len(readable.Bits)*strconv.IntSize {
			return reason("control_descriptor_invalid")
		}
		readable.Bits[fd/strconv.IntSize] |= 1 << uint(fd%strconv.IntSize)
		timeout := syscall.NsecToTimeval(remaining.Nanoseconds())
		n, err := syscall.Select(fd+1, &readable, nil, nil, &timeout)
		if err == syscall.EINTR {
			continue
		}
		if err != nil {
			return err
		}
		if n == 0 {
			continue
		}
		var b [1]byte
		n, err = syscall.Read(fd, b[:])
		if err == syscall.EINTR || err == syscall.EAGAIN {
			continue
		}
		if err != nil {
			return err
		}
		if n == 0 {
			return io.EOF
		}
		if b[0] == '\n' {
			return nil
		}
		count++
	}
	return reason("control_line_too_long")
}
func emit(value any) error { return json.NewEncoder(os.Stdout).Encode(value) }

func phase(parent context.Context, ctl *controller, socks, target string, duration time.Duration, direction byte) (bool, error) {
	pool := &sockets{all: make(map[net.Conn]struct{})}
	defer pool.close()
	prep, cancelPrep := context.WithTimeout(parent, 20*time.Second)
	defer cancelPrep()
	conns := make([]net.Conn, workers)
	for i := range conns {
		c, err := connect(prep, pool, socks, target)
		if err != nil {
			return false, reason("worker_setup_failed")
		}
		conns[i] = c
		if err = prime(prep, c); err != nil {
			return false, reason("worker_prime_failed")
		}
	}
	persistent, err := connect(prep, pool, socks, target)
	if err != nil {
		return false, reason("probe_setup_failed")
	}
	if err = prime(prep, persistent); err != nil {
		return false, reason("probe_prime_failed")
	}
	cancelPrep()
	if err = emit(map[string]any{"event": "start", "direction": string(direction)}); err != nil {
		return false, err
	}
	if err = ctl.ack(parent); err != nil {
		return false, err
	}
	start := time.Now()
	hard := start.Add(duration + tailLimit)
	ctx, cancel := context.WithDeadline(parent, hard)
	closed := make(chan struct{})
	stopClose := context.AfterFunc(ctx, func() { pool.close(); close(closed) })
	defer func() {
		cancel()
		if !stopClose() {
			<-closed
		}
	}()
	perWorker := int(duration / time.Second * blocksPerSec)
	probeCount := int(duration / probeInterval)
	blocks := make([]sample, workers*perWorker)
	newProbes, existingProbes := make([]sample, probeCount), make([]sample, probeCount)
	var connections atomic.Int64
	connections.Store(workers)
	var bulk, probes sync.WaitGroup
	bulk.Add(workers)
	for worker, first := range conns {
		go func(worker int, c net.Conn) {
			defer bulk.Done()
			defer func() { pool.drop(c) }()
			scratch := make([]byte, len(pattern))
			for i := 0; i < perWorker; i++ {
				index := i*workers + worker
				offset := time.Duration(index) * time.Second / (workers * blocksPerSec)
				s := scheduled(i, worker, offset)
				err := waitUntil(ctx, start.Add(offset))
				if err == nil {
					s.Attempted, s.StartedNS = true, time.Since(start).Nanoseconds()
					if i > 0 && i%rotateBlocks == 0 {
						pool.drop(c)
						c = nil
					}
					if c == nil {
						c, err = connect(ctx, pool, socks, target)
						if err == nil {
							connections.Add(1)
						}
					}
					if err == nil {
						err = c.SetDeadline(boundedDeadline(ctx, 15*time.Second))
					}
					if err == nil {
						err = transfer(c, direction, scratch)
					}
					if err != nil {
						pool.drop(c)
						c = nil
					}
				}
				complete(&s, start, err)
				blocks[index] = s
			}
		}(worker, first)
	}
	// New connections arrive independently, so a slow probe never postpones the
	// creation of the next probe. The fixed sample count bounds goroutine count.
	probes.Add(1)
	go func() {
		defer probes.Done()
		var pending sync.WaitGroup
		for i := 0; i < probeCount; i++ {
			offset := time.Duration(i)*probeInterval + time.Millisecond
			s := scheduled(i, -1, offset)
			if err := waitUntil(ctx, start.Add(offset)); err != nil {
				complete(&s, start, err)
				newProbes[i] = s
				continue
			}
			pending.Add(1)
			go func(i int, s sample) {
				defer pending.Done()
				s.Attempted, s.StartedNS = true, time.Since(start).Nanoseconds()
				op, stop := context.WithTimeout(ctx, requestLimit)
				defer stop()
				c, err := connect(op, pool, socks, target)
				if err == nil {
					body := probePayload('N', i)
					err = sendProbe(c, body)
					if err == nil {
						err = receiveProbe(c, body)
					}
				}
				complete(&s, start, err) // Close is outside the first-echo clock.
				pool.drop(c)
				newProbes[i] = s
			}(i, s)
		}
		pending.Wait()
	}()
	// One established connection is pipelined: the scheduled writer does not
	// wait for earlier echoes. The reader verifies type/sequence-specific bodies.
	type pingJob struct {
		sample sample
		sent   bool
	}
	jobs := make(chan pingJob, probeCount)
	probes.Add(2)
	go func() {
		defer probes.Done()
		defer close(jobs)
		broken := false
		for i := 0; i < probeCount; i++ {
			offset := time.Duration(i)*probeInterval + 126*time.Millisecond
			s := scheduled(i, -1, offset)
			err := waitUntil(ctx, start.Add(offset))
			if err == nil && broken {
				err = reason("established_connection_unavailable")
			}
			if err == nil {
				s.Attempted, s.StartedNS = true, time.Since(start).Nanoseconds()
				err = persistent.SetWriteDeadline(boundedDeadline(ctx, requestLimit))
				if err == nil {
					err = sendProbe(persistent, probePayload('E', i))
				}
				if err != nil {
					broken = true
					pool.drop(persistent)
				}
			}
			if err != nil {
				complete(&s, start, err)
			}
			jobs <- pingJob{s, err == nil}
		}
	}()
	go func() {
		defer probes.Done()
		defer pool.drop(persistent)
		for job := range jobs {
			s := job.sample
			if job.sent {
				until := start.Add(time.Duration(s.StartedNS)).Add(requestLimit)
				if hard.Before(until) {
					until = hard
				}
				err := persistent.SetReadDeadline(until)
				if err == nil {
					err = receiveProbe(persistent, probePayload('E', s.Index))
				}
				complete(&s, start, err)
				if err != nil {
					pool.drop(persistent)
				}
			}
			existingProbes[s.Index] = s
		}
	}()
	bulk.Wait()
	bulkEnd := time.Now()
	probes.Wait()
	probeEnd := time.Now()
	// The final inter-arrival slot belongs to the offered-load window, not an
	// arbitrary idle tail. Slower work extends this same measured resource window.
	paddingStart := time.Now()
	waitErr := waitUntil(ctx, start.Add(duration))
	end := time.Now()
	padding := time.Duration(0)
	if paddingStart.Before(start.Add(duration)) {
		padding = end.Sub(paddingStart)
	}
	elapsed := end.Sub(start).Seconds()
	if err = emit(map[string]any{"event": "measurement_end", "direction": string(direction),
		"elapsed_seconds": elapsed, "measurement_start_unix_ns": start.UnixNano(),
		"measurement_end_unix_ns": end.UnixNano()}); err != nil {
		return false, err
	}
	if err = ctl.ack(parent); err != nil {
		return false, err
	}
	good, failures, missedSlots, attempted := int64(0), 0, 0, 0
	var lastBlock, lastProbe int64
	for _, s := range blocks {
		if s.OK {
			good += blockBytes
		} else {
			failures++
		}
		if s.Attempted {
			attempted++
		}
		if s.FinishedNS > lastBlock {
			lastBlock = s.FinishedNS
		}
		if s.Attempted && time.Duration(s.StartedNS-s.ScheduledNS) >= time.Second/blocksPerSec {
			missedSlots++
		}
	}
	for _, samples := range [][]sample{newProbes, existingProbes} {
		for _, s := range samples {
			if s.FinishedNS > lastProbe {
				lastProbe = s.FinishedNS
			}
		}
	}
	newSummary, existingSummary := summary(newProbes, duration), summary(existingProbes, duration)
	valid := failures == 0 && good == int64(workers*perWorker*blockBytes) && waitErr == nil &&
		newSummary["failures"].(int) == 0 && existingSummary["failures"].(int) == 0
	tail := end.Sub(start.Add(duration))
	onSchedule := missedSlots == 0 && tail <= time.Second/blocksPerSec
	result := map[string]any{"event": "finish", "direction": string(direction), "valid": valid,
		"fixture": "paced_v1", "workers": workers, "blocks_per_worker_second": blocksPerSec,
		"blocks_per_worker": perWorker, "block_bytes": blockBytes, "rotate_blocks": rotateBlocks,
		"expected_blocks": workers * perWorker, "expected_bytes": int64(workers * perWorker * blockBytes),
		"block_attempts": attempted, "block_failures": failures, "verified_bytes": good,
		"target_seconds": duration.Seconds(), "elapsed_seconds": elapsed,
		"offered_mbps": float64(workers*blocksPerSec*blockBytes) * 8 / 1e6,
		"mbps":         float64(good) * 8 / elapsed / 1e6, "connections": connections.Load(),
		"measurement_start_unix_ns": start.UnixNano(), "measurement_end_unix_ns": end.UnixNano(),
		"bulk_finished_seconds": bulkEnd.Sub(start).Seconds(), "probes_collected_seconds": probeEnd.Sub(start).Seconds(),
		"last_block_finished_seconds": float64(lastBlock) / 1e9, "last_probe_finished_seconds": float64(lastProbe) / 1e9,
		"scheduled_window_padding_seconds": padding.Seconds(), "measurement_tail_seconds": tail.Seconds(),
		"probe_collection_tail_seconds": probeEnd.Sub(bulkEnd).Seconds(),
		"missed_worker_slots":           missedSlots, "equal_rate_eligible": valid && onSchedule,
		"equal_rate_rule": "all samples valid, no block starts one worker period late, total tail <= one worker period; compare actual mbps as well",
		"block_results":   summary(blocks, duration), "new_connection_first_echo": newSummary,
		"established_connection_echo": existingSummary, "probe_interval_ms": probeInterval.Milliseconds(),
		"new_probe_offset_ms": 1, "established_probe_offset_ms": 126, "phase_deadline_seconds": (duration + tailLimit).Seconds()}
	if err = emit(result); err != nil {
		return false, err
	}
	if err = ctl.ack(parent); err != nil {
		return false, err
	}
	return valid, nil
}

func run() error {
	socks := flag.String("socks", "", "SOCKS5 IPv4 loopback endpoint; empty means direct control")
	target := flag.String("target", "", "IPv4 loopback load.go target endpoint")
	duration := flag.Duration("duration", 30*time.Second, "whole seconds, 1s..60s")
	flag.Parse()
	if *duration < time.Second || *duration > time.Minute || *duration%time.Second != 0 {
		return reason("invalid_duration")
	}
	for _, endpoint := range []string{*target, *socks} {
		if endpoint == "" && endpoint == *socks && *target != "" {
			continue
		}
		host, port, err := net.SplitHostPort(endpoint)
		ip := net.ParseIP(host)
		if err != nil || port == "" || ip.To4() == nil || !ip.IsLoopback() {
			return reason("loopback_endpoint_required")
		}
	}
	signals, stopSignals := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stopSignals()
	ctx, cancel := context.WithTimeout(signals, 2*(*duration+tailLimit)+3*time.Minute)
	ctl := &controller{}
	outputClosed := make(chan struct{})
	stopOutput := context.AfterFunc(ctx, func() { os.Stdout.Close(); close(outputClosed) })
	defer func() {
		cancel()
		if !stopOutput() {
			<-outputClosed
		}
		os.Stdin.Close()
	}()
	for _, direction := range []byte{'U', 'D'} {
		valid, err := phase(ctx, ctl, *socks, *target, *duration, direction)
		if err != nil {
			return err
		}
		if !valid {
			return reason("invalid_paced_sample")
		}
	}
	return nil
}
func main() {
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, errorCode(err))
		os.Exit(1)
	}
}
