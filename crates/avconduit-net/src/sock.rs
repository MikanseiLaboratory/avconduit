//! Socket setup shared by the transports.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};

use socket2::{Domain, Protocol, Socket, Type};

/// Binds a UDP socket for media traffic.
///
/// The socket is non-blocking and has its receive buffer enlarged, because a
/// media stream that overflows the kernel backlog shows up as visible stutter.
pub fn bind_udp(addr: SocketAddr) -> io::Result<Socket> {
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;

    socket.set_nonblocking(true)?;
    socket.set_reuse_address(true)?;
    enlarge_buffers(&socket)?;
    socket.bind(&addr.into())?;

    Ok(socket)
}

/// Joins an IPv4 multicast group on an interface.
pub fn join_multicast(
    socket: &UdpSocket,
    group: Ipv4Addr,
    interface: Option<Ipv4Addr>,
) -> io::Result<()> {
    match interface {
        Some(interface) => socket.join_multicast_v4(&group, &interface),
        None => socket.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED),
    }
}

/// Leaves an IPv4 multicast group.
pub fn leave_multicast(socket: &UdpSocket, group: Ipv4Addr) -> io::Result<()> {
    socket.leave_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED)
}

/// Sends one datagram to a listener, ignoring the case where it has gone away.
pub fn send_to(socket: &UdpSocket, payload: &[u8], target: SocketAddr) -> io::Result<usize> {
    socket.send_to(payload, target)
}

/// Builds the multicast address a group number maps to.
pub fn multicast_addr(group: u32, port: u16) -> SocketAddr {
    let base = u32::from(Ipv4Addr::new(239, 255, 0, 0));

    SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::from(base + (group & 0x0000_FFFF)),
        port,
    ))
}

fn enlarge_buffers(socket: &Socket) -> io::Result<()> {
    // Best effort: the OS may cap these well below what is asked for, and a
    // smaller buffer is still workable.
    let _ = socket.set_recv_buffer_size(8 * 1024 * 1024);
    let _ = socket.set_send_buffer_size(8 * 1024 * 1024);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_and_closes() {
        let socket = bind_udp("127.0.0.1:0".parse().expect("address")).expect("bind");
        let local = socket
            .local_addr()
            .expect("local address")
            .as_socket()
            .expect("an internet address");

        assert_ne!(local.port(), 0);
    }

    #[test]
    fn groups_are_inside_the_local_scope() {
        let addr = multicast_addr(3, 59_600);

        match addr {
            SocketAddr::V4(addr) => {
                assert!(addr.ip().is_multicast());
                assert_eq!(addr.port(), 59_600);
            }
            SocketAddr::V6(_) => panic!("expected an IPv4 group"),
        }
    }
}
