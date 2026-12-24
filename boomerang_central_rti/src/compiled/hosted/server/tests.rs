use super::super::io::tests::{frame, sockets};
use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn terminal_flush_services_healthy_peers_after_another_write_fails() {
    let (mut broken, _remote) = sockets().await;
    broken.shutdown().await.unwrap();
    let (healthy, mut remote) = sockets().await;
    let frame = frame(b"coordination");
    let timeout = Duration::from_secs(1);
    let deadline = Deadline::now() + timeout;
    let mut writers = JoinSet::new();
    for stream in [broken, healthy] {
        let (_, writer) = io::split(stream, timeout);
        let (sender, receiver) = channel::bounded();
        sender
            .send(frame.clone(), Class::Coordination, deadline)
            .unwrap();
        drop(sender);
        writers.spawn(writer_loop(writer, receiver, timeout));
    }
    let mut received = vec![0; frame.len()];
    let (finished, delivered) = tokio::join!(
        finish_writers(&mut writers, deadline),
        tokio::time::timeout_at(deadline, remote.read_exact(&mut received)),
    );
    assert!(finished.is_err());
    delivered.unwrap().unwrap();
    assert_eq!(received, frame);
    assert!(writers.is_empty());
}

#[tokio::test]
async fn async_server_transfer_waits_for_a_busy_writer() {
    let (socket, mut remote) = sockets().await;
    let frame = frame(b"coordination");
    let timeout = Duration::from_secs(1);
    let deadline = Deadline::now() + timeout;
    let (_, writer) = io::split(socket, timeout);
    let (sender, receiver) = channel::bounded();
    let mut writers = JoinSet::new();
    writers.spawn(writer_loop(writer, receiver, timeout));
    let frames = QUEUE_CAPACITY * 3;
    let expected = frame.repeat(frames);
    let consumer = tokio::spawn(async move {
        let mut received = vec![0; expected.len()];
        tokio::time::timeout_at(deadline, remote.read_exact(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, expected);
    });
    for _ in 0..frames {
        transfer(
            &sender,
            frame.clone(),
            Class::Coordination,
            deadline,
            &mut writers,
        )
        .await
        .unwrap();
    }
    drop(sender);
    finish_writers(&mut writers, deadline).await.unwrap();
    consumer.await.unwrap();
}
