use crate::{
    Error,
    model::{Authentication, InboundProtocol, PanelSnapshot, UserSnapshot},
    ssr, vmess,
};
use std::{collections::HashMap, sync::Arc};

pub struct ReplayCaches {
    pub vmess: Arc<vmess::ReplayCache>,
    pub ssr: Arc<ssr::ReplayCache>,
}
impl Default for ReplayCaches {
    fn default() -> Self {
        Self {
            vmess: Arc::new(vmess::ReplayCache::default()),
            ssr: Arc::new(ssr::ReplayCache::default_shared()),
        }
    }
}

pub enum Kind {
    Disabled,
    Trojan,
    Vmess(Arc<vmess::Authenticator>),
    Ssr(Arc<ssr::Authenticator>),
}

pub struct Inbound {
    pub kind: Kind,
    credentials: HashMap<u64, String>,
}
impl Inbound {
    pub fn trojan() -> Self {
        Self {
            kind: Kind::Trojan,
            credentials: HashMap::new(),
        }
    }

    pub fn build(snapshot: &PanelSnapshot, replays: &ReplayCaches) -> Result<Self, Error> {
        let credentials = match &snapshot.users {
            UserSnapshot::Disabled => HashMap::new(),
            UserSnapshot::Active(users) => {
                users.iter().map(|u| (u.id, u.credential.clone())).collect()
            }
        };
        let kind = match &snapshot.authentication {
            Authentication::Disabled => Kind::Disabled,
            Authentication::Trojan => Kind::Trojan,
            Authentication::Vmess(users) => Kind::Vmess(Arc::new(vmess::Authenticator::new(
                users
                    .iter()
                    .map(|(id, uuid)| vmess::Identity::new(*id, *uuid))
                    .collect::<Result<Vec<_>, _>>()?,
                replays.vmess.clone(),
            )?)),
            Authentication::Ssr {
                carrier_password,
                users,
            } => Kind::Ssr(Arc::new(ssr::Authenticator::with_replay_cache(
                ssr::Carrier {
                    password: carrier_password.clone(),
                },
                users
                    .iter()
                    .map(|(id, password)| ssr::Identity {
                        user_id: *id,
                        password: password.clone(),
                    })
                    .collect(),
                replays.ssr.clone(),
            )?)),
        };
        Ok(Self { kind, credentials })
    }

    pub fn credential(&self, user_id: u64) -> Result<&str, Error> {
        self.credentials
            .get(&user_id)
            .map(String::as_str)
            .ok_or(Error::Auth)
    }

    pub fn matches(&self, protocol: InboundProtocol) -> bool {
        matches!(
            (&self.kind, protocol),
            (Kind::Disabled, _)
                | (Kind::Trojan, InboundProtocol::Trojan)
                | (Kind::Vmess(_), InboundProtocol::Vmess)
                | (Kind::Ssr(_), InboundProtocol::Ssr)
        )
    }
}
