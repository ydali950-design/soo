use soo::{
    Error,
    vmess::{self, Authenticator, Identity, ReplayCache},
};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
#[test]
fn invalid_configuration_and_duplicate_identities() {
    assert!(ReplayCache::new(0).is_err());
    assert!(ReplayCache::new(65537).is_err());
    assert!(
        Authenticator::new(
            vec![
                Identity::new(1, [1; 16]).unwrap(),
                Identity::new(2, [1; 16]).unwrap()
            ],
            Arc::default()
        )
        .is_err()
    );
    assert!(
        Authenticator::new(
            vec![
                Identity::new(1, [1; 16]).unwrap(),
                Identity::new(1, [2; 16]).unwrap()
            ],
            Arc::default()
        )
        .is_err()
    );
}
#[tokio::test]
async fn disabled_snapshot_and_wrong_authentication_fail_closed() {
    for identities in [vec![], vec![Identity::new(7, [1; 16]).unwrap()]] {
        let auth = Authenticator::new(identities, Arc::default()).unwrap();
        let (mut client, server) = tokio::io::duplex(64);
        client.write_all(&[0; 16]).await.unwrap();
        assert!(matches!(
            vmess::accept(Box::new(server), &auth).await,
            Err(Error::Auth)
        ));
    }
}
