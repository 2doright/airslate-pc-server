use std::{
    io::{self, ErrorKind, Read, Write},
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use tracing::{info, warn};

use crate::{
    app::lifecycle::SessionLifecycle,
    error::AppError,
    protocol::{
        DesktopUnit, HANDSHAKE_REQUEST_SIZE, HandshakeError as ProtocolHandshakeError,
        HandshakeErrorCode, HandshakeResponse, Packet, PacketType, ProtocolError, decode_header,
        decode_packet, encode_packet,
    },
    workspace::WorkspaceService,
};

pub const HANDSHAKE_PORT: u16 = 48562;
const HANDSHAKE_IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_CONCURRENT_HANDSHAKES: usize = 16;

#[derive(Clone)]
pub struct HandshakeService {
    workspace: WorkspaceService,
    lifecycle: Arc<SessionLifecycle>,
}

impl HandshakeService {
    pub fn new(workspace: WorkspaceService, lifecycle: Arc<SessionLifecycle>) -> Self {
        Self {
            workspace,
            lifecycle,
        }
    }

    pub fn bind() -> Result<TcpListener, AppError> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, HANDSHAKE_PORT);
        Ok(TcpListener::bind(bind_addr)?)
    }

    pub fn serve(&self, listener: TcpListener) -> Result<(), AppError> {
        self.serve_with_timeout(listener, HANDSHAKE_IO_TIMEOUT)
    }

    fn serve_with_timeout(
        &self,
        listener: TcpListener,
        io_timeout: Duration,
    ) -> Result<(), AppError> {
        info!(address = %listener.local_addr()?, "phase 4 handshake service listening");
        let active_connections = Arc::new(AtomicUsize::new(0));

        for incoming in listener.incoming() {
            let mut stream = match incoming {
                Ok(stream) => stream,
                Err(error) if is_transient_accept_error(&error) => {
                    warn!(error = %error, "transient error accepting handshake connection");
                    continue;
                }
                Err(error) => return Err(AppError::Io(error)),
            };

            let peer_addr = match stream.peer_addr() {
                Ok(peer_addr) => peer_addr,
                Err(error) => {
                    warn!(error = %error, "failed to resolve handshake peer address");
                    continue;
                }
            };
            let SocketAddr::V4(peer_addr) = peer_addr else {
                warn!(peer = %peer_addr, "ignored non-ipv4 handshake peer");
                continue;
            };

            let Some(slot) =
                try_acquire_handshake_slot(&active_connections, MAX_CONCURRENT_HANDSHAKES)
            else {
                warn!(
                    peer = %peer_addr,
                    limit = MAX_CONCURRENT_HANDSHAKES,
                    "rejected handshake connection while worker slots are full"
                );
                continue;
            };

            let service = self.clone();
            if let Err(error) = thread::Builder::new()
                .name("handshake-conn".into())
                .spawn(move || {
                    let _slot = slot;
                    if let Err(error) =
                        service.handle_connection(&mut stream, *peer_addr.ip(), io_timeout)
                    {
                        warn!(peer = %peer_addr, error = %error, "failed to handle handshake connection");
                    }
                })
            {
                warn!(peer = %peer_addr, error = %error, "failed to spawn handshake worker");
            }
        }

        Ok(())
    }

    fn handle_connection(
        &self,
        stream: &mut TcpStream,
        peer_ip: Ipv4Addr,
        io_timeout: Duration,
    ) -> Result<(), AppError> {
        let deadline = Instant::now() + io_timeout;
        let request_bytes = read_handshake_request(stream, deadline)?;
        let response_bytes = self.handle_request_bytes(&request_bytes, peer_ip)?;
        write_all_with_deadline(stream, &response_bytes, deadline)?;
        Ok(())
    }

    pub fn handle_request_bytes(
        &self,
        request_bytes: &[u8],
        peer_ip: Ipv4Addr,
    ) -> Result<Vec<u8>, AppError> {
        let response_packet =
            self.build_response_packet(request_bytes, HandshakePeer::Network(peer_ip));
        encode_packet(&response_packet).map_err(AppError::from)
    }

    pub fn handle_usb_request_bytes(
        &self,
        request_bytes: &[u8],
        connection_id: u64,
    ) -> Result<Vec<u8>, AppError> {
        let response_packet =
            self.build_response_packet(request_bytes, HandshakePeer::Usb(connection_id));
        encode_packet(&response_packet).map_err(AppError::from)
    }

    fn build_response_packet(&self, request_bytes: &[u8], peer: HandshakePeer) -> Packet {
        match self.build_handshake_response(request_bytes, peer) {
            Ok(response) => Packet::HandshakeResponse(response),
            Err(error) => Packet::HandshakeError(error),
        }
    }

    fn build_handshake_response(
        &self,
        request_bytes: &[u8],
        peer: HandshakePeer,
    ) -> Result<HandshakeResponse, ProtocolHandshakeError> {
        match decode_header(request_bytes) {
            Ok(header) if header.packet_type == PacketType::HandshakeRequest => {}
            Ok(_) => {
                return Err(handshake_error(
                    HandshakeErrorCode::InvalidRequest,
                    "expected handshake request",
                ));
            }
            Err(ProtocolError::UnsupportedProtocolVersion(_)) => {
                return Err(handshake_error(
                    HandshakeErrorCode::UnsupportedProtocol,
                    "unsupported protocol version",
                ));
            }
            Err(_) => {
                return Err(handshake_error(
                    HandshakeErrorCode::InvalidRequest,
                    "invalid handshake header",
                ));
            }
        }

        let request = match decode_packet(request_bytes) {
            Ok(Packet::HandshakeRequest(request)) => request,
            Ok(_) => {
                return Err(handshake_error(
                    HandshakeErrorCode::InvalidRequest,
                    "expected handshake request",
                ));
            }
            Err(ProtocolError::UnsupportedProtocolVersion(_)) => {
                return Err(handshake_error(
                    HandshakeErrorCode::UnsupportedProtocol,
                    "unsupported protocol version",
                ));
            }
            Err(_) => {
                return Err(handshake_error(
                    HandshakeErrorCode::InvalidRequest,
                    "invalid handshake request",
                ));
            }
        };

        let workspace = self
            .workspace
            .current_workspace()
            .map_err(map_app_error_to_handshake)?;
        let desktop_width_px = workspace.monitor.pixel_width;
        let desktop_height_px = workspace.monitor.pixel_height;

        let session_id = match peer {
            HandshakePeer::Network(peer_ip) => {
                self.lifecycle.create_session(request.client_id, peer_ip)
            }
            HandshakePeer::Usb(connection_id) => self
                .lifecycle
                .create_usb_session(request.client_id, connection_id),
        }
        .map_err(map_app_error_to_handshake)?;

        Ok(HandshakeResponse {
            session_id,
            desktop_width_px,
            desktop_height_px,
            desktop_unit: DesktopUnit::Pixel,
        })
    }
}

#[derive(Clone, Copy)]
enum HandshakePeer {
    Network(Ipv4Addr),
    Usb(u64),
}

struct HandshakeSlot {
    active: Arc<AtomicUsize>,
}

impl Drop for HandshakeSlot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn try_acquire_handshake_slot(active: &Arc<AtomicUsize>, limit: usize) -> Option<HandshakeSlot> {
    if active.load(Ordering::Acquire) >= limit {
        return None;
    }
    active.fetch_add(1, Ordering::AcqRel);
    Some(HandshakeSlot {
        active: active.clone(),
    })
}

fn is_transient_accept_error(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionReset
            | ErrorKind::ConnectionAborted
            | ErrorKind::Interrupted
            | ErrorKind::NetworkDown
            | ErrorKind::NetworkUnreachable
            | ErrorKind::HostUnreachable
    )
}

fn read_handshake_request(stream: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>, AppError> {
    let mut request = [0_u8; HANDSHAKE_REQUEST_SIZE];
    let mut read_len = 0;

    while read_len < HANDSHAKE_REQUEST_SIZE {
        let remaining = remaining_before_deadline(deadline, "handshake request read timed out")?;
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut request[read_len..]) {
            Ok(0) => break,
            Ok(chunk_len) => read_len += chunk_len,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(AppError::Io(error)),
        }
    }

    Ok(request[..read_len].to_vec())
}

fn write_all_with_deadline(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Instant,
) -> Result<(), AppError> {
    while !bytes.is_empty() {
        let remaining = remaining_before_deadline(deadline, "handshake response write timed out")?;
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(bytes) {
            Ok(0) => {
                return Err(AppError::Io(io::Error::new(
                    ErrorKind::WriteZero,
                    "failed to write handshake response",
                )));
            }
            Ok(written) => bytes = &bytes[written..],
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(AppError::Io(error)),
        }
    }

    Ok(())
}

fn remaining_before_deadline(
    deadline: Instant,
    message: &'static str,
) -> Result<Duration, AppError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(AppError::Io(io::Error::new(ErrorKind::TimedOut, message)));
    }
    Ok(remaining)
}

fn map_app_error_to_handshake(error: AppError) -> ProtocolHandshakeError {
    match error {
        AppError::SessionAlreadyActive => handshake_error(
            HandshakeErrorCode::AlreadyConnected,
            "session already active",
        ),
        AppError::Workspace(_) => handshake_error(
            HandshakeErrorCode::NoActiveWorkspace,
            "no active workspace is available",
        ),
        _ => handshake_error(HandshakeErrorCode::InternalError, "internal server error"),
    }
}

fn handshake_error(code: HandshakeErrorCode, message: &'static str) -> ProtocolHandshakeError {
    ProtocolHandshakeError {
        error_code: code,
        message: message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::{
        app::lifecycle::{SessionLifecycle, SessionStatusBus},
        protocol::{
            HandshakeErrorCode, HandshakeRequest, Packet, SessionDisconnect, decode_packet,
            encode_packet,
        },
        session::SessionService,
        udp_ingest::{IncomingEvent, IncomingEventSink},
        workspace::{ActiveWorkspace, MonitorId, MonitorInfo, WorkspaceSnapshot},
    };

    use super::*;

    #[test]
    fn valid_handshake_request_returns_handshake_response() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("request should encode");

        let response_bytes = service
            .handle_request_bytes(&request_bytes, test_ip())
            .expect("response should encode");

        let packet = decode_packet(&response_bytes).expect("response should decode");
        let Packet::HandshakeResponse(response) = packet else {
            panic!("expected handshake response");
        };

        assert!(!response.session_id.is_empty());
        assert_eq!(response.desktop_width_px, 2560);
        assert_eq!(response.desktop_height_px, 1600);
        assert_eq!(response.desktop_unit, DesktopUnit::Pixel);
    }

    #[test]
    fn unsupported_protocol_version_returns_handshake_error() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let mut request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("request should encode");
        request_bytes[5] = 2;

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::UnsupportedProtocol);
    }

    #[test]
    fn invalid_request_length_returns_handshake_error() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let mut request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("request should encode");
        request_bytes.pop();

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::InvalidRequest);
    }

    #[test]
    fn invalid_packet_type_returns_handshake_error() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let request_bytes = encode_packet(&Packet::SessionDisconnect(SessionDisconnect {
            session_id: "session-a".to_string(),
        }))
        .expect("request should encode");

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::InvalidRequest);
    }

    #[test]
    fn empty_client_id_returns_handshake_error() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let mut request_bytes = [0_u8; HANDSHAKE_REQUEST_SIZE];
        request_bytes[0..4].copy_from_slice(&0x4153_4C54_u32.to_le_bytes());
        request_bytes[4] = 1;
        request_bytes[5] = 1;

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::InvalidRequest);
    }

    #[test]
    fn active_session_returns_already_connected_error() {
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());
        let request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("request should encode");

        let first_packet = decode_packet(
            &service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("first response should encode"),
        )
        .expect("first response should decode");
        assert!(matches!(first_packet, Packet::HandshakeResponse(_)));

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("second response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::AlreadyConnected);
    }

    #[test]
    fn missing_workspace_returns_no_active_workspace_error() {
        let service = HandshakeService::new(no_workspace_service(), test_lifecycle());
        let request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "client-a".to_string(),
        }))
        .expect("request should encode");

        let response = decode_error_packet(
            service
                .handle_request_bytes(&request_bytes, test_ip())
                .expect("response should encode"),
        );

        assert_eq!(response.error_code, HandshakeErrorCode::NoActiveWorkspace);
    }

    #[test]
    fn stalled_connection_does_not_block_valid_handshake_and_times_out() {
        let listener =
            TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).expect("bind loopback");
        let addr = listener.local_addr().expect("listener address");
        let service = HandshakeService::new(test_workspace_service(), test_lifecycle());

        thread::spawn(move || {
            let _ = service.serve_with_timeout(listener, Duration::from_millis(200));
        });

        let mut stalled = TcpStream::connect(addr).expect("stalled client connects");
        stalled
            .write_all(&[0x54, 0x4C, 0x53, 0x41])
            .expect("partial header writes");

        let mut healthy = TcpStream::connect(addr).expect("healthy client connects");
        healthy
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        let request_bytes = encode_packet(&Packet::HandshakeRequest(HandshakeRequest {
            client_id: "tablet-01".to_string(),
        }))
        .expect("request should encode");
        healthy
            .write_all(&request_bytes)
            .expect("request should write");

        let mut response_bytes = Vec::new();
        healthy
            .read_to_end(&mut response_bytes)
            .expect("response should read");
        let packet = decode_packet(&response_bytes).expect("response should decode");
        assert!(matches!(packet, Packet::HandshakeResponse(_)));

        stalled
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("stalled read timeout");
        let mut sink = [0_u8; 16];
        match stalled.read(&mut sink) {
            Ok(0) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) => {}
            other => panic!("expected stalled peer to be closed on timeout, got {other:?}"),
        }
    }

    #[test]
    fn transient_accept_errors_are_classified_separately_from_fatal_errors() {
        for kind in [
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::Interrupted,
            ErrorKind::NetworkDown,
            ErrorKind::NetworkUnreachable,
            ErrorKind::HostUnreachable,
        ] {
            assert!(is_transient_accept_error(&io::Error::new(
                kind,
                "transient"
            )));
        }

        let fatal = io::Error::new(ErrorKind::InvalidInput, "fatal");
        assert!(!is_transient_accept_error(&fatal));
    }

    #[test]
    fn handshake_slot_limit_releases_on_drop() {
        let active = Arc::new(AtomicUsize::new(0));
        let first = try_acquire_handshake_slot(&active, 1).expect("first slot");
        assert!(try_acquire_handshake_slot(&active, 1).is_none());
        drop(first);
        assert!(try_acquire_handshake_slot(&active, 1).is_some());
    }

    fn decode_error_packet(response_bytes: Vec<u8>) -> ProtocolHandshakeError {
        let packet = decode_packet(&response_bytes).expect("response should decode");
        let Packet::HandshakeError(response) = packet else {
            panic!("expected handshake error");
        };
        response
    }

    fn test_ip() -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 0, 10)
    }

    fn test_lifecycle() -> Arc<SessionLifecycle> {
        Arc::new(SessionLifecycle::new(
            SessionService::shared(),
            Arc::new(NoopSink),
            SessionStatusBus::shared(),
        ))
    }

    struct NoopSink;

    impl IncomingEventSink for NoopSink {
        fn emit(&self, _event: IncomingEvent) {}
    }

    fn test_workspace_service() -> WorkspaceService {
        WorkspaceService::from_snapshot(WorkspaceSnapshot {
            monitors: vec![test_monitor()],
            active_monitor_id: Some(MonitorId::new("DISPLAY1".to_string())),
            active_workspace: Some(ActiveWorkspace {
                monitor: test_monitor(),
            }),
        })
    }

    fn no_workspace_service() -> WorkspaceService {
        WorkspaceService::from_snapshot(WorkspaceSnapshot {
            monitors: vec![],
            active_monitor_id: None,
            active_workspace: None,
        })
    }

    fn test_monitor() -> MonitorInfo {
        MonitorInfo {
            id: MonitorId::new("DISPLAY1".to_string()),
            device_name: "\\\\.\\DISPLAY1".to_string(),
            is_primary: true,
            pixel_width: 2560,
            pixel_height: 1600,
            virtual_left: 0,
            virtual_top: 0,
            virtual_right: 2560,
            virtual_bottom: 1600,
        }
    }
}
