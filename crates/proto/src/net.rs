use std::io;
use std::net::{SocketAddr, UdpSocket};

use socket2::{Domain, Protocol, Socket, Type};

/// Room for a keyframe burst (a 1440p keyframe can be several hundred KB) on either side.
const BUFFER_BYTES: usize = 8 << 20;

/// A UDP socket bound to `addr`, with big send and receive buffers.
pub fn udp_socket(addr: SocketAddr) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    // The OS may refuse a size outright rather than cap it (macOS refuses 8 MB, just past its
    // limit, and would leave a 9 KB send buffer): halve until it takes.
    let mut size = BUFFER_BYTES;
    while size >= 256 << 10 && socket.set_recv_buffer_size(size).is_err() {
        size /= 2;
    }
    let mut size = BUFFER_BYTES;
    while size >= 256 << 10 && socket.set_send_buffer_size(size).is_err() {
        size /= 2;
    }
    socket.bind(&addr.into())?;
    Ok(socket.into())
}
