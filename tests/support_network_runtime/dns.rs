use hickory_resolver::proto::{
    op::Message,
    rr::{RData, Record, RecordType, rdata::A, rdata::AAAA},
};
use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
};
use tokio::{net::UdpSocket, task::JoinHandle};

pub struct DnsFixture {
    pub address: SocketAddr,
    pub queries: Arc<Mutex<Vec<(String, RecordType)>>>,
    task: JoinHandle<()>,
}

impl DnsFixture {
    pub async fn new(v4: Ipv4Addr, v6: Ipv6Addr) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let queries = Arc::new(Mutex::new(Vec::new()));
        let recorded = queries.clone();
        let task = tokio::spawn(async move {
            let mut buffer = [0; 4096];
            loop {
                let (size, peer) = socket.recv_from(&mut buffer).await.unwrap();
                let request = Message::from_vec(&buffer[..size]).unwrap();
                let mut answer = Message::response(request.metadata.id, request.metadata.op_code);
                answer.metadata.recursion_desired = request.metadata.recursion_desired;
                answer.metadata.recursion_available = true;
                answer.edns = request.edns;
                for query in request.queries {
                    recorded
                        .lock()
                        .unwrap()
                        .push((query.name().to_string(), query.query_type()));
                    let data = match query.query_type() {
                        RecordType::A => Some(RData::A(A(v4))),
                        RecordType::AAAA => Some(RData::AAAA(AAAA(v6))),
                        _ => None,
                    };
                    if let Some(data) = data {
                        answer.add_answer(Record::from_rdata(query.name().clone(), 1, data));
                    }
                    answer.add_query(query);
                }
                socket
                    .send_to(&answer.to_vec().unwrap(), peer)
                    .await
                    .unwrap();
            }
        });
        Self {
            address,
            queries,
            task,
        }
    }

    pub async fn finish(mut self) {
        self.task.abort();
        assert!(matches!((&mut self.task).await, Err(error) if error.is_cancelled()));
    }
}

impl Drop for DnsFixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}
