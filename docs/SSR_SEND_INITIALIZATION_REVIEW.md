# SSR发送端重复初始化核查

核验源码为`a0d31f9252355fe2eeb186c5944e9f123ae789fb`。相关SSR代码与`Cargo.lock`均与`11dbab5`相同。本轮只读核查，没有叠加SSR产品改动，也没有据此宣称吞吐收益。

## 已确认的实现

[`AuthStream::queue_frame`](../src/ssr/stream.rs)在一次调用内生成一个24字节`chunk_key`，随后两次调用[`crypto::mac`](../src/ssr/crypto.rs)。后者每次执行`Hmac<Sha1>::new_from_slice`，因此存在同帧、同key的重复初始化。两次MAC的输入不同，分别认证长度头和完整帧前缀；它们的原有2字节、4字节截断是协议的一部分。

锁定依赖为`hmac 0.12.1`、`sha1 0.10.7`、`digest 0.10.7`、`block-buffer 0.10.4`。已读取对应版本的`hmac/src/optim.rs`、`digest/src/core_api/wrapper.rs`、`sha1/src/lib.rs`和`block-buffer/src/lib.rs`：HMAC包装、摘要状态和块缓冲均以内嵌状态实现Clone，未使用堆分配。现有初始化本身也没有堆分配，不能把复用初态描述成消除HMAC堆分配。复制临时状态和栈空间仍有成本。

## 采样证据的边界

原始文件为私有证据目录下的：

```text
.local/performance-ab/opt4-evidence/diagnostic-cpu-ssr-collected/ssr-1-soo/cpu-U.script.txt
.local/performance-ab/opt4-evidence/diagnostic-cpu-ssr-collected/ssr-1-soo/cpu-D.script.txt
```

对应`cpu-U.json`、`cpu-D.json`均为`valid=true`、`lost_samples=0`。诊断提交为`1bd5c820e12bee912d4d400cc78c28b18edf6e51`，其产品源码、`Cargo.toml`和`Cargo.lock`与`11dbab5`相同，但使用附符号、帧指针的诊断构建，不能将诊断程序吞吐当作正常release吞吐。

| 服务端采样项 | SSR上传 | SSR下载 |
| --- | ---: | ---: |
| 总样本 | 656 | 582 |
| HMAC初始化，调用栈包含 / 叶节点命中 | 15 / 1 | 9 / 1 |
| 初始化样本中同时包含APIC中断 | 3 | 2 |
| 初始化且位于`queue_frame` | 1 | 9 |
| 调用栈包含`crypto::mac` | 134 | 196 |
| 调用栈包含`sha1::compress::x86::digest_blocks` | 124 | 189 |

这些调用栈会重叠，不能相加。下载初始化的9/582不能直接推算可节省的CPU比例，更不能把全部MAC和SHA-1压缩计入重复初始化成本。现有证据不足以认定它是主要瓶颈。

## 后续独立因素的范围

如另行实施，只调整`queue_frame`及必要导入：使用成熟库对本帧key初始化一次HMAC，在任何`update`前克隆初态，再分别完成原来的两次独立MAC。不延续已经处理长度头的状态，不跨帧缓存，不改变key派生、序号推进、认证输入、截断、比较或协议字节。临时状态保留在同步函数内，不加入连接持久状态。

保持Pending、取消、ACK、半关闭、缓冲容量及计量顺序。`src/server.rs`仍在`flush().await?`成功后执行`meter.add`。不能以提速为由削减认证工作或提前计费。

验收至少包含已有精确用例：

- `ssr::stream::tests::auth_and_cipher_reuse_drained_storage_for_short_and_full_writes`
- `buffered_control_ack_resumes_backpressure_before_small_request`
- `cancelled_partial_flush_preserves_full_and_short_downlink_records`
- `downlink_propagates_zero_write_and_peer_loss`

保留已有空ACK、单字节帧、8100/8101分片、连续多序号的完整线流比较及序号耗尽拒写，补64字节分组附近和最后有效序号到耗尽的连续处理覆盖。预期值沿用`tests/ssr_codec.rs`中独立重新初始化MAC的实现，避免测试与产品同时改成同一种复用逻辑。功能和Mihomo互通通过后，再在授权Linux测试机独立执行三轮性能对照。出现吞吐、同速CPU、尾延迟或内存退步则不合入。
