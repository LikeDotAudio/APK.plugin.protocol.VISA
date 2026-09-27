// Part of the APK.audio project — http://APK.audio — made by Anthony Kuzub
// MIT Licence. Free, for everyone, for ever. Full text in LICENSE at the root.
//! Test fixtures shared by more than one of `visa`'s test modules.

/// A client whose `Connection` nobody drives — exactly the state of the
/// queue while the drain thread sleeps in `broker_backoff`. Capacity 10,
/// as the scan, the heartbeat and the write daemon each use. The
/// `Connection` owns a runtime of its own, which may not be dropped inside
/// an async context, so it lives on a plain thread until the returned
/// sender is used or dropped — and then its channel closes.
pub(super) fn stalled_client() -> (rumqttc::Client, std::sync::mpsc::Sender<()>) {
    let options = rumqttc::MqttOptions::new("visa-outage-test", "127.0.0.1", 9);
    let (client, connection) = rumqttc::Client::new(options, 10);
    let (close, closed) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = closed.recv();
        drop(connection);
    });
    (client, close)
}
