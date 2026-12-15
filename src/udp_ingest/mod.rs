use std::{
    io::{self, ErrorKind},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket},
    sync::Arc,
};

use tracing::{info, warn};

use crate::{
    app::lifecycle::SessionLifecycle,
    error::AppError,
    protocol::{GestureFrame, Packet, SessionDisconnect, StylusFrame, decode_packet},
    session::{DisconnectDisposition, RealtimeFrameDisposition},
};

pub const STYLUS_DATA_PORT: u16 = 48563;
const MAX_PACKET_SIZE: usize = 256;
#[cfg(windows)]
const WSAEMSGSIZE: i32 = 10040;

#[derive(Debug, Clone, PartialEq)]
pub enum IncomingEvent {
    Stylus {
        session_id: String,
        source_ip: Ipv4Addr,
        frame: StylusFrame,
    },
    Gesture {
        session_id: String,
        source_ip: Ipv4Addr,
        frame: GestureFrame,
    },
    SessionEnded {
        session_id: String,
        source_ip: Ipv4Addr,
    },
    UsbStylus {
        session_id: String,
        frame: StylusFrame,
    },
    UsbGesture {
        session_id: String,
        frame: GestureFrame,
    },
    UsbSessionEnded {
        session_id: String,
    },
}

pub trait IncomingEventSink: Send + Sync {
    fn emit(&self, event: IncomingEvent);
}

pub struct UdpIngestService {
    lifecycle: Arc<SessionLifecycle>,
}

impl UdpIngestService {
    pub fn new(lifecycle: Arc<SessionLifecycle>) -> Self {
        Self { lifecycle }
    }

    pub fn bind() -> Result<UdpSocket, AppError> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, STYLUS_DATA_PORT);
        Ok(UdpSocket::bind(bind_addr)?)
    }

    pub fn serve(&self, socket: UdpSocket) -> Result<(), AppError> {
        info!(address = %socket.local_addr()?, "phase 5 udp ingest listening");

        let mut buffer = [0_u8; MAX_PACKET_SIZE];
        loop {
            let (len, source_addr) = match socket.recv_from(&mut buffer) {
                Ok(received) => received,
                Err(error) if is_recoverable_udp_recv_error(&error) => {
                    warn!(error = %error, "ignored transient or oversized udp datagram error");
                    continue;
                }
                Err(error) => return Err(AppError::Io(error)),
            };
            self.dispatch_datagram(source_addr, &buffer[..len]);
        }
    }

    fn dispatch_datagram(&self, source_addr: SocketAddr, bytes: &[u8]) {
        if let Some((event, false)) = self.parse_and_route(source_addr, bytes) {
            self.lifecycle.emit_incoming(event);
        }
    }

    #[cfg(test)]
    pub fn process_datagram(&self, source_addr: SocketAddr, bytes: &[u8]) -> Option<IncomingEvent> {
        let (event, event_emitted) = self.parse_and_route(source_addr, bytes)?;
        if !event_emitted {
            self.lifecycle.emit_incoming(event.clone());
        }
        Some(event)
    }

    fn parse_and_route(
        &self,
        source_addr: SocketAddr,
        bytes: &[u8],
    ) -> Option<(IncomingEvent, bool)> {
        let SocketAddr::V4(source_addr) = source_addr else {
            warn!(source = %source_addr, "ignored non-ipv4 udp packet");
            return None;
        };
        let source_ip = *source_addr.ip();

        let packet = match decode_packet(bytes) {
            Ok(packet) => packet,
            Err(error) => {
                warn!(source = %source_addr, error = %error, "failed to decode udp packet");
                return None;
            }
        };

        let (event, event_emitted) = match packet {
            Packet::StylusFrame(frame) => (self.handle_stylus_frame(source_ip, frame), false),
            Packet::GestureFrame(frame) => (self.handle_gesture_frame(source_ip, frame), false),
            Packet::SessionDisconnect(packet) => {
                (self.handle_disconnect_packet(source_ip, packet), true)
            }
            Packet::HandshakeRequest(_)
            | Packet::HandshakeResponse(_)
            | Packet::HandshakeError(_) => {
                warn!(source = %source_addr, "ignored non-realtime udp packet type");
                (None, false)
            }
        };

        event.map(|event| (event, event_emitted))
    }

    fn handle_stylus_frame(
        &self,
        source_ip: Ipv4Addr,
        frame: StylusFrame,
    ) -> Option<IncomingEvent> {
        let disposition = match self.lifecycle.accept_realtime_source(source_ip) {
            Ok(disposition) => disposition,
            Err(error) => {
                warn!(source_ip = %source_ip, error = %error, "failed to inspect stylus session state");
                return None;
            }
        };

        match disposition {
            RealtimeFrameDisposition::Accepted { session_id } => Some(IncomingEvent::Stylus {
                session_id,
                source_ip,
                frame,
            }),
            RealtimeFrameDisposition::IgnoredNoActiveSession => {
                info!(source_ip = %source_ip, "ignored stylus frame without active session");
                None
            }
            RealtimeFrameDisposition::IgnoredSourceIpMismatch { bound_ip } => {
                info!(source_ip = %source_ip, bound_ip = %bound_ip, "ignored stylus frame from mismatched source ip");
                None
            }
            RealtimeFrameDisposition::IgnoredTransportMismatch => {
                info!(source_ip = %source_ip, "ignored network stylus frame for USB session");
                None
            }
        }
    }

    fn handle_gesture_frame(
        &self,
        source_ip: Ipv4Addr,
        frame: GestureFrame,
    ) -> Option<IncomingEvent> {
        let disposition = match self.lifecycle.accept_realtime_source(source_ip) {
            Ok(disposition) => disposition,
            Err(error) => {
                warn!(source_ip = %source_ip, error = %error, "failed to inspect gesture session state");
                return None;
            }
        };

        match disposition {
            RealtimeFrameDisposition::Accepted { session_id } => {
                info!(
                    session_id = %session_id,
                    source_ip = %source_ip,
                    gesture = ?frame.gesture_type,
                    state = ?frame.state,
                    seq = frame.seq,
                    val1 = frame.val1,
                    val2 = frame.val2,
                    val3 = frame.val3,
                    val4 = frame.val4,
                    "accepted gesture frame"
                );
                Some(IncomingEvent::Gesture {
                    session_id,
                    source_ip,
                    frame,
                })
            }
            RealtimeFrameDisposition::IgnoredNoActiveSession => {
                info!(source_ip = %source_ip, "ignored gesture frame without active session");
                None
            }
            RealtimeFrameDisposition::IgnoredSourceIpMismatch { bound_ip } => {
                info!(source_ip = %source_ip, bound_ip = %bound_ip, "ignored gesture frame from mismatched source ip");
                None
            }
            RealtimeFrameDisposition::IgnoredTransportMismatch => {
                info!(source_ip = %source_ip, "ignored network gesture frame for USB session");
                None
            }
        }
    }

    fn handle_disconnect_packet(
        &self,
        source_ip: Ipv4Addr,
        packet: SessionDisconnect,
    ) -> Option<IncomingEvent> {
        let disposition = match self.lifecycle.handle_udp_disconnect(source_ip, &packet) {
            Ok(disposition) => disposition,
            Err(error) => {
                warn!(source_ip = %source_ip, error = %error, "failed to inspect disconnect session state");
                return None;
            }
        };

        match disposition {
            DisconnectDisposition::Released {
                session_id,
                peer_ip,
            } => Some(IncomingEvent::SessionEnded {
                session_id,
                source_ip: peer_ip,
            }),
            DisconnectDisposition::IgnoredNoActiveSession => {
                info!(source_ip = %source_ip, "ignored session disconnect without active session");
                None
            }
            DisconnectDisposition::IgnoredSessionIdMismatch => {
                info!(source_ip = %source_ip, session_id = %packet.session_id, "ignored session disconnect with mismatched session id");
                None
            }
            DisconnectDisposition::IgnoredSourceIpMismatch { bound_ip } => {
                info!(source_ip = %source_ip, bound_ip = %bound_ip, session_id = %packet.session_id, "ignored session disconnect from mismatched source ip");
                None
            }
            DisconnectDisposition::IgnoredTransportMismatch => {
                info!(source_ip = %source_ip, "ignored network disconnect for USB session");
                None
            }
        }
    }
}

fn is_recoverable_udp_recv_error(error: &io::Error) -> bool {
    if error.kind() == ErrorKind::Interrupted {
        return true;
    }

    #[cfg(windows)]
    if error.raw_os_error() == Some(WSAEMSGSIZE) {
        return true;
    }

    false
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Arc, Mutex, mpsc},
        thread,
        time::Duration,
    };

    use crate::{
        app::lifecycle::{SessionLifecycle, SessionStatusBus},
        protocol::{
            GestureFrame, GestureState, GestureType, HandshakeRequest, Packet, SessionDisconnect,
            StylusEventType, StylusFlags, StylusFrame, encode_packet,
        },
        session::{SessionService, SharedSessionService},
    };

    use super::*;

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<IncomingEvent>>,
    }

    impl IncomingEventSink for RecordingSink {
        fn emit(&self, event: IncomingEvent) {
            self.events.lock().expect("sink should lock").push(event);
        }
    }

    fn test_service() -> (UdpIngestService, Arc<RecordingSink>, SharedSessionService) {
        let session = SessionService::shared();
        let sink = Arc::new(RecordingSink::default());
        let lifecycle = Arc::new(SessionLifecycle::new(
            session.clone(),
            sink.clone(),
            SessionStatusBus::shared(),
        ));
        let service = UdpIngestService::new(lifecycle);
        (service, sink, session)
    }

    fn create_test_session(session: &SharedSessionService) -> String {
        session
            .lock()
            .expect("session should lock")
            .create_session("client-a", Ipv4Addr::new(192, 168, 0, 10))
            .expect("session should be created")
            .session_id()
            .as_str()
            .to_owned()
    }

    fn test_addr(ip_last: u8, port: u16) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(192, 168, 0, ip_last), port))
    }

    fn stylus_packet() -> Vec<u8> {
        encode_packet(&Packet::StylusFrame(StylusFrame {
            seq: 1,
            timestamp: 10,
            x: 100,
            y: 200,
            pressure: 0.5,
            tilt_x: 0,
            tilt_y: 0,
            event_type: StylusEventType::Move,
            flags: StylusFlags(0b0000_0001),
            reserved_ext: 0,
        }))
        .expect("stylus packet should encode")
    }

    fn gesture_packet() -> Vec<u8> {
        encode_packet(&Packet::GestureFrame(GestureFrame {
            gesture_type: GestureType::TwoPan,
            state: GestureState::Update,
            seq: 2,
            timestamp: 11,
            val1: 1.0,
            val2: 2.0,
            val3: 3.0,
            val4: 4.0,
        }))
        .expect("gesture packet should encode")
    }

    #[test]
    fn stylus_packet_emits_event_with_active_session() {
        let (service, sink, session) = test_service();
        let session_id = create_test_session(&session);

        let event = service.process_datagram(test_addr(10, 9000), &stylus_packet());

        assert!(matches!(
            event,
            Some(IncomingEvent::Stylus {
                session_id: ref actual_session_id,
                source_ip,
                ..
            }) if actual_session_id == &session_id && source_ip == Ipv4Addr::new(192, 168, 0, 10)
        ));
        assert_eq!(sink.events.lock().expect("sink should lock").len(), 1);
    }

    #[test]
    fn gesture_packet_emits_event_with_active_session() {
        let (service, _, session) = test_service();
        let session_id = create_test_session(&session);

        let event = service.process_datagram(test_addr(10, 9001), &gesture_packet());

        assert!(matches!(
            event,
            Some(IncomingEvent::Gesture {
                session_id: ref actual_session_id,
                source_ip,
                ..
            }) if actual_session_id == &session_id && source_ip == Ipv4Addr::new(192, 168, 0, 10)
        ));
    }

    #[test]
    fn realtime_packet_without_active_session_is_ignored() {
        let (service, sink, _) = test_service();

        let event = service.process_datagram(test_addr(10, 9000), &stylus_packet());

        assert_eq!(event, None);
        assert!(sink.events.lock().expect("sink should lock").is_empty());
    }

    #[test]
    fn realtime_packet_from_different_ip_is_ignored_after_handshake_binding() {
        let (service, sink, session) = test_service();
        create_test_session(&session);

        let first_event = service.process_datagram(test_addr(10, 9000), &stylus_packet());
        let second_event = service.process_datagram(test_addr(11, 9001), &gesture_packet());

        assert!(first_event.is_some());
        assert_eq!(second_event, None);
        assert_eq!(sink.events.lock().expect("sink should lock").len(), 1);
    }

    #[test]
    fn same_ip_different_port_is_accepted() {
        let (service, sink, session) = test_service();
        create_test_session(&session);

        let first_event = service.process_datagram(test_addr(10, 9000), &stylus_packet());
        let second_event = service.process_datagram(test_addr(10, 9100), &gesture_packet());

        assert!(first_event.is_some());
        assert!(second_event.is_some());
        assert_eq!(sink.events.lock().expect("sink should lock").len(), 2);
    }

    #[test]
    fn valid_session_disconnect_releases_session() {
        let (service, sink, session) = test_service();
        let session_id = create_test_session(&session);

        let _ = service.process_datagram(test_addr(10, 9000), &stylus_packet());
        let packet = encode_packet(&Packet::SessionDisconnect(SessionDisconnect {
            session_id: session_id.clone(),
        }))
        .expect("disconnect packet should encode");

        let event = service.process_datagram(test_addr(10, 9002), &packet);

        assert_eq!(
            event,
            Some(IncomingEvent::SessionEnded {
                session_id,
                source_ip: Ipv4Addr::new(192, 168, 0, 10),
            })
        );
        assert_eq!(sink.events.lock().expect("sink should lock").len(), 2);
        assert!(
            !session
                .lock()
                .expect("session should lock")
                .has_active_session()
        );
    }

    #[test]
    fn wrong_session_disconnect_is_ignored() {
        let (service, sink, session) = test_service();
        create_test_session(&session);

        let packet = encode_packet(&Packet::SessionDisconnect(SessionDisconnect {
            session_id: "wrong-session-id".to_string(),
        }))
        .expect("disconnect packet should encode");

        let event = service.process_datagram(test_addr(10, 9000), &packet);

        assert_eq!(event, None);
        assert!(sink.events.lock().expect("sink should lock").is_empty());
    }

    #[test]
    fn invalid_udp_packet_is_ignored() {
        let (service, sink, _) = test_service();

        let event = service.process_datagram(test_addr(10, 9000), &[1, 2, 3, 4]);

        assert_eq!(event, None);
        assert!(sink.events.lock().expect("sink should lock").is_empty());
    }

    #[test]
    fn handshake_packet_over_udp_is_ignored() {
        let (service, sink, session) = test_service();
        create_test_session(&session);

        let packet = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("handshake packet should encode");

        let event = service.process_datagram(test_addr(10, 9000), &packet);

        assert_eq!(event, None);
        assert!(sink.events.lock().expect("sink should lock").is_empty());
    }

    struct ChannelSink {
        sender: Mutex<mpsc::Sender<IncomingEvent>>,
    }

    impl IncomingEventSink for ChannelSink {
        fn emit(&self, event: IncomingEvent) {
            if let Ok(sender) = self.sender.lock() {
                let _ = sender.send(event);
            }
        }
    }

    #[test]
    fn oversized_udp_datagram_does_not_stop_udp_ingest_service() {
        let server_socket =
            UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).expect("bind loopback");
        let server_addr = server_socket.local_addr().expect("server addr");

        let session = SessionService::shared();
        session
            .lock()
            .expect("session should lock")
            .create_session("tablet-01", Ipv4Addr::LOCALHOST)
            .expect("session should be created");

        let (sender, receiver) = mpsc::channel();
        let lifecycle = Arc::new(SessionLifecycle::new(
            session,
            Arc::new(ChannelSink {
                sender: Mutex::new(sender),
            }),
            SessionStatusBus::shared(),
        ));
        let service = UdpIngestService::new(lifecycle);

        thread::spawn(move || {
            let _ = service.serve(server_socket);
        });

        let client = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).expect("client");
        let oversized = vec![0xAB_u8; MAX_PACKET_SIZE * 2];
        client
            .send_to(&oversized, server_addr)
            .expect("oversized datagram should send");
        client
            .send_to(&stylus_packet(), server_addr)
            .expect("valid stylus datagram should send");

        let received = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("udp ingest should remain alive after oversized datagram");
        assert!(matches!(received, IncomingEvent::Stylus { .. }));
    }

    #[test]
    fn recoverable_udp_errors_are_classified_accurately() {
        let interrupted = io::Error::new(ErrorKind::Interrupted, "recoverable");
        assert!(is_recoverable_udp_recv_error(&interrupted));

        #[cfg(windows)]
        {
            let oversized = io::Error::from_raw_os_error(WSAEMSGSIZE);
            assert!(is_recoverable_udp_recv_error(&oversized));
        }

        let fatal = io::Error::new(ErrorKind::InvalidInput, "fatal");
        assert!(!is_recoverable_udp_recv_error(&fatal));
    }
}
