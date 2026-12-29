use super::*;
use std::{
    pin::Pin,
    task::{Context, Poll},
};

// Like a framed protocol writer: write accepts into memory; flush reaches the socket.
struct BufferedFailure {
    accepted: usize,
    fail_at: usize,
}
impl AsyncWrite for BufferedFailure {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let size = data.len().min(3);
        self.accepted += size;
        Poll::Ready(Ok(size))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(if self.accepted >= self.fail_at {
            Err(std::io::ErrorKind::BrokenPipe.into())
        } else {
            Ok(())
        })
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.poll_flush(cx)
    }
}

#[tokio::test]
async fn buffered_bytes_are_billed_only_after_each_successful_flush() {
    let users = Registry::default();
    let credential = "a".repeat(56);
    users
        .apply(
            crate::model::UserSnapshot::Active(vec![crate::model::User {
                id: 7,
                credential: credential.clone(),
                speed_mbps: 0.0,
                max_ips: 0,
                forbidden_ips: vec![],
                forbidden_ports: vec![],
                disconnect_ips: Default::default(),
            }]),
            0.0,
        )
        .unwrap();
    let lease = users
        .acquire(&credential, "127.0.0.1".parse().unwrap())
        .unwrap();
    for (fail_at, expected) in [(3, 0), (6, 3)] {
        let mut writer = BufferedFailure {
            accepted: 0,
            fail_at,
        };
        let meter = Meter::default();
        assert!(
            write_counted(
                &mut writer,
                b"abcdef",
                false,
                &lease,
                &meter,
                &Activity::new()
            )
            .await
            .is_err()
        );
        assert_eq!(meter.take(&[]).iter().map(|v| v.d).sum::<u64>(), expected);
    }
    let mut writer = BufferedFailure {
        accepted: 0,
        fail_at: 0,
    };
    assert!(
        write_counted(
            &mut writer,
            &[],
            false,
            &lease,
            &Meter::default(),
            &Activity::new()
        )
        .await
        .is_err()
    );
}
