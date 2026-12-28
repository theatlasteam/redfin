//! ConfigFS USB gadget, pure-Rust DHCPv4 server, and TCP debug shell (`org.redfin.usb`).

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::symlink;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use redfin_sdk::{BoardConfig, Capability, RpcError, RpcRequest, RpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{run_service_loop, unix_timestamp_secs, EventEmitter, GonkError, ServiceOptions};

pub const SERVICE_NAME: &str = "org.redfin.usb";
const GADGET_ROOT: &str = "/sys/kernel/config/usb_gadget/redfin";
const UDC_CLASS_DIR: &str = "/sys/class/udc";
const DEFAULT_GADGET_IP: Ipv4Addr = Ipv4Addr::new(172, 16, 42, 1);
const DEFAULT_HOST_IP: Ipv4Addr = Ipv4Addr::new(172, 16, 42, 2);
const DEFAULT_NETMASK: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 0);
const DEFAULT_DEBUG_PORT: u16 = 2222;

const DHCP_MAGIC_COOKIE: [u8; 4] = [99, 130, 83, 99];
const DHCP_OP_BOOTREQUEST: u8 = 1;
const DHCP_OP_BOOTREPLY: u8 = 2;
const DHCP_MSG_DISCOVER: u8 = 1;
const DHCP_MSG_OFFER: u8 = 2;
const DHCP_MSG_REQUEST: u8 = 3;
const DHCP_MSG_ACK: u8 = 5;
const DHCP_OPT_SUBNET_MASK: u8 = 1;
const DHCP_OPT_LEASE_TIME: u8 = 51;
const DHCP_OPT_MSG_TYPE: u8 = 53;
const DHCP_OPT_SERVER_ID: u8 = 54;
const DHCP_OPT_END: u8 = 255;
const DHCP_LEASE_SECS: u32 = 3600;

const FBIOGET_VSCREENINFO: u32 = 0x4600;
const FBIOGET_FSCREENINFO: u32 = 0x4602;

#[repr(C)]
#[derive(Clone, Copy)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    _rest: [u32; 20],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    fb_type: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

/// Active DHCPv4 lease entry reported via `get_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DhcpLease {
    pub mac: String,
    pub ip: String,
    pub expires_at: u64,
}

/// Current USB gadget status snapshot returned by `org.redfin.usb::get_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbStatus {
    pub enabled: bool,
    pub gadget_state: String,
    pub udc: Option<String>,
    pub interface: Option<String>,
    pub ip_address: Option<String>,
    pub debug_port: Option<u16>,
    pub leases: Vec<DhcpLease>,
}

/// Decoded DHCPv4 request packet fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpRequest {
    pub xid: u32,
    pub flags: u16,
    pub chaddr: [u8; 6],
    pub msg_type: u8,
}

impl DhcpRequest {
    pub fn mac_string(&self) -> String {
        let m = self.chaddr;
        format!(
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            m[0], m[1], m[2], m[3], m[4], m[5]
        )
    }
}

/// Parse a raw UDP DHCPv4 packet (BOOTREQUEST with magic cookie and option 53).
pub fn parse_dhcp_request(buf: &[u8]) -> Option<DhcpRequest> {
    if buf.len() < 244 {
        return None;
    }
    if buf[0] != DHCP_OP_BOOTREQUEST {
        return None;
    }
    if buf[236..240] != DHCP_MAGIC_COOKIE {
        return None;
    }

    let xid = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let flags = u16::from_be_bytes([buf[10], buf[11]]);
    let mut chaddr = [0u8; 6];
    chaddr.copy_from_slice(&buf[28..34]);

    let mut msg_type = None;
    let mut i = 240;
    while i < buf.len() {
        let opt = buf[i];
        i += 1;
        if opt == 0 {
            continue; // pad
        }
        if opt == DHCP_OPT_END {
            break;
        }
        if i >= buf.len() {
            break;
        }
        let len = buf[i] as usize;
        i += 1;
        if i + len > buf.len() {
            break;
        }
        if opt == DHCP_OPT_MSG_TYPE && len >= 1 {
            msg_type = Some(buf[i]);
        }
        i += len;
    }

    Some(DhcpRequest {
        xid,
        flags,
        chaddr,
        msg_type: msg_type?,
    })
}

/// Encode a DHCPv4 reply (`DHCPOFFER` or `DHCPACK`) with subnet mask only.
/// Intentionally omits the Router (option 3) and DNS (option 6) options so
/// connecting the phone never hijacks the host PC's default internet route.
pub fn encode_dhcp_reply(
    req: &DhcpRequest,
    reply_type: u8,
    yiaddr: Ipv4Addr,
    server_id: Ipv4Addr,
    subnet_mask: Ipv4Addr,
    lease_secs: u32,
) -> Vec<u8> {
    let mut pkt = vec![0u8; 300];
    pkt[0] = DHCP_OP_BOOTREPLY;
    pkt[1] = 1; // HTYPE Ethernet
    pkt[2] = 6; // HLEN MAC
    pkt[3] = 0; // hops
    pkt[4..8].copy_from_slice(&req.xid.to_be_bytes());
    pkt[10..12].copy_from_slice(&req.flags.to_be_bytes());
    pkt[16..20].copy_from_slice(&yiaddr.octets());
    pkt[20..24].copy_from_slice(&server_id.octets());
    pkt[28..34].copy_from_slice(&req.chaddr);
    pkt[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);

    let mut pos = 240;
    // Option 53: DHCP Message Type
    pkt[pos..pos + 3].copy_from_slice(&[DHCP_OPT_MSG_TYPE, 1, reply_type]);
    pos += 3;
    // Option 54: Server Identifier
    pkt[pos..pos + 2].copy_from_slice(&[DHCP_OPT_SERVER_ID, 4]);
    pkt[pos + 2..pos + 6].copy_from_slice(&server_id.octets());
    pos += 6;
    // Option 51: IP Address Lease Time
    pkt[pos..pos + 2].copy_from_slice(&[DHCP_OPT_LEASE_TIME, 4]);
    pkt[pos + 2..pos + 6].copy_from_slice(&lease_secs.to_be_bytes());
    pos += 6;
    // Option 1: Subnet Mask (NO option 3 router / NO option 6 DNS!)
    pkt[pos..pos + 2].copy_from_slice(&[DHCP_OPT_SUBNET_MASK, 4]);
    pkt[pos + 2..pos + 6].copy_from_slice(&subnet_mask.octets());
    pos += 6;
    // Option 255: End
    pkt[pos] = DHCP_OPT_END;
    pos += 1;
    pkt.truncate(pos.max(300));
    pkt
}

/// Build the matching reply packet for a `DHCPDISCOVER` or `DHCPREQUEST`.
pub fn build_dhcp_response(
    raw: &[u8],
    host_ip: Ipv4Addr,
    server_ip: Ipv4Addr,
    subnet_mask: Ipv4Addr,
) -> Option<(DhcpRequest, u8, Vec<u8>)> {
    let req = parse_dhcp_request(raw)?;
    let reply_type = match req.msg_type {
        DHCP_MSG_DISCOVER => DHCP_MSG_OFFER,
        DHCP_MSG_REQUEST => DHCP_MSG_ACK,
        _ => return None,
    };
    let pkt = encode_dhcp_reply(&req, reply_type, host_ip, server_ip, subnet_mask, DHCP_LEASE_SECS);
    Some((req, reply_type, pkt))
}

fn write_attr(path: &Path, val: &str) -> std::io::Result<()> {
    fs::write(path, val)
}

fn setup_configfs_gadget(board: &BoardConfig, stop: &AtomicBool) -> Result<String, GonkError> {
    let configfs_parent = Path::new("/sys/kernel/config/usb_gadget");
    if !configfs_parent.exists() {
        return Err(GonkError::Unavailable(
            "/sys/kernel/config/usb_gadget not mounted".into(),
        ));
    }

    let root = Path::new(GADGET_ROOT);
    fs::create_dir_all(root.join("strings/0x409"))?;
    fs::create_dir_all(root.join("configs/c.1/strings/0x409"))?;

    // Unbind existing UDC before mutating attributes (ignore errors if already unbound).
    let udc_file = root.join("UDC");
    let _ = write_attr(&udc_file, "\n");

    let vid = if board.usb.vendor_id.is_empty() {
        "0x1d6b"
    } else {
        board.usb.vendor_id.as_str()
    };
    let pid = if board.usb.product_id.is_empty() {
        "0x0104"
    } else {
        board.usb.product_id.as_str()
    };
    let mfg = if board.usb.manufacturer.is_empty() {
        "ProjectRedfin"
    } else {
        board.usb.manufacturer.as_str()
    };
    let prod = if board.usb.product.is_empty() {
        "Redfin"
    } else {
        board.usb.product.as_str()
    };
    let serial = format!("redfin-{}", board.codename);

    write_attr(&root.join("idVendor"), vid)?;
    write_attr(&root.join("idProduct"), pid)?;
    let _ = write_attr(&root.join("bcdDevice"), "0x0200");
    let _ = write_attr(&root.join("bcdUSB"), "0x0200");
    let _ = write_attr(&root.join("bDeviceClass"), "0xef");
    let _ = write_attr(&root.join("bDeviceSubClass"), "0x02");
    let _ = write_attr(&root.join("bDeviceProtocol"), "0x01");

    write_attr(&root.join("strings/0x409/serialnumber"), &serial)?;
    write_attr(&root.join("strings/0x409/manufacturer"), mfg)?;
    write_attr(&root.join("strings/0x409/product"), prod)?;

    write_attr(
        &root.join("configs/c.1/strings/0x409/configuration"),
        "Redfin USB",
    )?;
    let _ = write_attr(&root.join("configs/c.1/MaxPower"), "500");

    // Configure RNDIS function (best-effort attributes matching Windows/Linux hosts).
    let mut rndis_dir = root.join("functions/rndis.usb0");
    if let Err(err) = fs::create_dir_all(&rndis_dir) {
        if board.codename != "lavender" || err.kind() != std::io::ErrorKind::NotFound {
            return Err(err.into());
        }
        // Qualcomm's downstream 4.4 gadget driver registers rndis_bam.
        rndis_dir = root.join("functions/rndis_bam.rndis");
        fs::create_dir_all(&rndis_dir)?;
    }
    let _ = write_attr(&rndis_dir.join("class"), "0xef");
    let _ = write_attr(&rndis_dir.join("subclass"), "0x04");
    let _ = write_attr(&rndis_dir.join("protocol"), "0x01");
    let _ = write_attr(&rndis_dir.join("os_desc/interface.rndis/compatible_id"), "RNDIS");
    let _ = write_attr(&rndis_dir.join("os_desc/interface.rndis/sub_compatible_id"), "5162001");
    let rndis_link = root.join("configs/c.1/rndis.usb0");
    if !rndis_link.exists() {
        symlink(&rndis_dir, &rndis_link)?;
    }

    // Best-effort OS descriptors so Windows recognizes RNDIS cleanly.
    let _ = write_attr(&root.join("os_desc/use"), "1");
    let _ = write_attr(&root.join("os_desc/b_vendor_code"), "0xcd");
    let _ = write_attr(&root.join("os_desc/qw_sign"), "MSFT100");
    let os_link = root.join("os_desc/c.1");
    if !os_link.exists() {
        let _ = symlink(root.join("configs/c.1"), &os_link);
    }

    // Optional ACM serial console — never fail gadget bind if kernel lacks f_acm.
    if board.usb.enable_acm {
        let acm_dir = root.join("functions/acm.GS0");
        match fs::create_dir_all(&acm_dir) {
            Ok(()) => {
                let acm_link = root.join("configs/c.1/acm.GS0");
                if !acm_link.exists() {
                    if let Err(err) = symlink(&acm_dir, &acm_link) {
                        eprintln!("[{SERVICE_NAME}] optional ACM symlink failed (ignored): {err}");
                    }
                }
            }
            Err(err) => {
                eprintln!("[{SERVICE_NAME}] optional ACM function unavailable (ignored): {err}");
            }
        }
    }

    // Wait up to 10s for a UDC controller under /sys/class/udc/*.
    let deadline = Instant::now() + Duration::from_secs(10);
    let udc_name = loop {
        if stop.load(Ordering::Relaxed) {
            return Err(GonkError::Failed("interrupted waiting for UDC".into()));
        }
        if let Ok(entries) = fs::read_dir(UDC_CLASS_DIR) {
            let mut names: Vec<String> = entries
                .flatten()
                .filter_map(|e| e.file_name().to_str().map(String::from))
                .collect();
            names.sort();
            if let Some(first) = names.into_iter().next() {
                break first;
            }
        }
        if Instant::now() >= deadline {
            return Err(GonkError::Unavailable(
                "no UDC found under /sys/class/udc after 10s".into(),
            ));
        }
        thread::sleep(Duration::from_millis(250));
    };

    write_attr(&udc_file, &format!("{udc_name}\n"))?;
    eprintln!("[{SERVICE_NAME}] bound USB gadget to UDC '{udc_name}'");
    Ok(udc_name)
}

fn find_usb_iface() -> Option<String> {
    for candidate in ["usb0", "rndis0"] {
        if Path::new(&format!("/sys/class/net/{candidate}")).exists() {
            return Some(candidate.to_string());
        }
    }
    None
}

#[repr(C)]
struct IfReqAddr {
    ifr_name: [u8; libc::IFNAMSIZ],
    ifr_addr: libc::sockaddr_in,
}

#[repr(C)]
struct IfReqFlags {
    ifr_name: [u8; libc::IFNAMSIZ],
    ifr_flags: libc::c_short,
    _pad: [u8; 22],
}

fn copy_ifname(name: &str) -> [u8; libc::IFNAMSIZ] {
    let mut out = [0u8; libc::IFNAMSIZ];
    let bytes = name.as_bytes();
    let len = bytes.len().min(libc::IFNAMSIZ - 1);
    out[..len].copy_from_slice(&bytes[..len]);
    out
}

fn make_sockaddr_in(ip: Ipv4Addr) -> libc::sockaddr_in {
    let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sa.sin_family = libc::AF_INET as libc::sa_family_t;
    sa.sin_addr = libc::in_addr {
        s_addr: u32::from_ne_bytes(ip.octets()),
    };
    sa
}

/// Configure `iface` with `ip`/`netmask` and bring it `IFF_UP | IFF_RUNNING`.
pub fn configure_interface_ipv4(
    iface: &str,
    ip: Ipv4Addr,
    netmask: Ipv4Addr,
) -> Result<(), GonkError> {
    // SAFETY: standard AF_INET SOCK_DGRAM socket for netdevice ioctls.
    let sock = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
    if sock < 0 {
        return Err(GonkError::Io(std::io::Error::last_os_error()));
    }

    let res = (|| {
        let mut req_addr = IfReqAddr {
            ifr_name: copy_ifname(iface),
            ifr_addr: make_sockaddr_in(ip),
        };
        // SAFETY: `req_addr` matches `struct ifreq` layout for `SIOCSIFADDR`.
        if unsafe { libc::ioctl(sock, libc::SIOCSIFADDR as libc::Ioctl, &mut req_addr) } < 0 {
            return Err(GonkError::Io(std::io::Error::last_os_error()));
        }

        let mut req_mask = IfReqAddr {
            ifr_name: copy_ifname(iface),
            ifr_addr: make_sockaddr_in(netmask),
        };
        // SAFETY: `req_mask` matches `struct ifreq` layout for `SIOCSIFNETMASK`.
        if unsafe { libc::ioctl(sock, libc::SIOCSIFNETMASK as libc::Ioctl, &mut req_mask) } < 0 {
            return Err(GonkError::Io(std::io::Error::last_os_error()));
        }

        let mut req_flags = IfReqFlags {
            ifr_name: copy_ifname(iface),
            ifr_flags: 0,
            _pad: [0u8; 22],
        };
        // SAFETY: fetch existing interface flags via `SIOCGIFFLAGS`.
        if unsafe { libc::ioctl(sock, libc::SIOCGIFFLAGS as libc::Ioctl, &mut req_flags) } < 0 {
            return Err(GonkError::Io(std::io::Error::last_os_error()));
        }
        req_flags.ifr_flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
        // SAFETY: apply updated interface flags via `SIOCSIFFLAGS`.
        if unsafe { libc::ioctl(sock, libc::SIOCSIFFLAGS as libc::Ioctl, &mut req_flags) } < 0 {
            return Err(GonkError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    })();

    // SAFETY: closing valid socket fd once.
    unsafe { libc::close(sock) };
    res
}

fn spawn_dhcp_server(
    iface: String,
    server_ip: Ipv4Addr,
    host_ip: Ipv4Addr,
    status: Arc<Mutex<UsbStatus>>,
    stop: Arc<AtomicBool>,
) {
    thread::spawn(move || {
        let sock = match UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 67))) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("[{SERVICE_NAME}] DHCP bind 0.0.0.0:67 failed: {err}");
                return;
            }
        };
        let _ = sock.set_broadcast(true);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(500)));

        if let Ok(c_if) = CString::new(iface.as_str()) {
            // SAFETY: `c_if` is valid NUL-terminated interface name for `SO_BINDTODEVICE`.
            let rc = unsafe {
                libc::setsockopt(
                    sock.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_BINDTODEVICE,
                    c_if.as_ptr() as *const libc::c_void,
                    c_if.as_bytes_with_nul().len() as libc::socklen_t,
                )
            };
            if rc < 0 {
                eprintln!(
                    "[{SERVICE_NAME}] SO_BINDTODEVICE({iface}) warning: {}",
                    std::io::Error::last_os_error()
                );
            }
        }

        eprintln!(
            "[{SERVICE_NAME}] DHCPv4 server ready on {iface}:67 (server={server_ip}, offer={host_ip})"
        );
        let mut buf = [0u8; 1500];
        let bcast = SocketAddr::from((Ipv4Addr::BROADCAST, 68));

        while !stop.load(Ordering::Relaxed) {
            match sock.recv_from(&mut buf) {
                Ok((n, _src)) => {
                    let Some((req, reply_type, pkt)) =
                        build_dhcp_response(&buf[..n], host_ip, server_ip, DEFAULT_NETMASK)
                    else {
                        continue;
                    };
                    if let Err(err) = sock.send_to(&pkt, bcast) {
                        eprintln!("[{SERVICE_NAME}] DHCP send_to failed: {err}");
                        continue;
                    }
                    if reply_type == DHCP_MSG_ACK {
                        let lease = DhcpLease {
                            mac: req.mac_string(),
                            ip: host_ip.to_string(),
                            expires_at: unix_timestamp_secs() + DHCP_LEASE_SECS as u64,
                        };
                        eprintln!("[{SERVICE_NAME}] DHCPACK {} -> {}", lease.mac, lease.ip);
                        if let Ok(mut st) = status.lock() {
                            st.leases.retain(|l| l.mac != lease.mac);
                            st.leases.push(lease);
                        }
                    }
                }
                Err(ref err)
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(err) => {
                    eprintln!("[{SERVICE_NAME}] DHCP recv error: {err}");
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

fn read_dmesg_output() -> String {
    if let Ok(out) = Command::new("dmesg").output() {
        let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.stderr.is_empty() {
            s.push_str(&String::from_utf8_lossy(&out.stderr));
        }
        if !s.is_empty() {
            return s;
        }
    }
    // Fallback to non-blocking read of /dev/kmsg.
    if let Ok(mut f) = fs::OpenOptions::new().read(true).open("/dev/kmsg") {
        // SAFETY: toggle O_NONBLOCK so reading kmsg returns available buffered lines.
        unsafe {
            let flags = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
            if flags >= 0 {
                libc::fcntl(f.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        let mut out = String::new();
        let mut buf = [0u8; 4096];
        for _ in 0..64 {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.push_str(&String::from_utf8_lossy(&buf[..n])),
                Err(_) => break,
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    "dmesg unavailable\n".to_string()
}

fn read_health_report() -> String {
    let uptime = fs::read_to_string("/proc/uptime").unwrap_or_else(|_| "unknown\n".into());
    let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let mem_summary: String = mem.lines().take(6).collect::<Vec<_>>().join("\n");
    let mounts = fs::read_to_string("/proc/mounts").unwrap_or_default();
    format!("=== uptime ===\n{uptime}=== meminfo ===\n{mem_summary}\n=== mounts ===\n{mounts}")
}

fn stream_fb0_dump(stream: &mut TcpStream) -> std::io::Result<()> {
    let fb_path = ["/dev/fb0", "/dev/graphics/fb0"]
        .into_iter()
        .find(|p| Path::new(p).exists());
    let Some(path) = fb_path else {
        return stream.write_all(b"ERR no framebuffer device\n");
    };

    let mut file = File::open(path)?;
    let fd = file.as_raw_fd();
    let mut var: FbVarScreeninfo = unsafe { std::mem::zeroed() };
    let mut fix: FbFixScreeninfo = unsafe { std::mem::zeroed() };
    // SAFETY: `var` and `fix` match kernel `fb_var_screeninfo` / `fb_fix_screeninfo`.
    let vr = unsafe { libc::ioctl(fd, FBIOGET_VSCREENINFO as libc::Ioctl, &mut var) };
    let fr = unsafe { libc::ioctl(fd, FBIOGET_FSCREENINFO as libc::Ioctl, &mut fix) };
    if vr < 0 || fr < 0 {
        return stream.write_all(b"ERR fb ioctl failed\n");
    }

    let header = format!(
        "{} {} {} {} {} {} {}\n",
        var.xres,
        var.yres,
        fix.line_length,
        var.bits_per_pixel,
        var.red.offset,
        var.green.offset,
        var.blue.offset
    );
    stream.write_all(header.as_bytes())?;

    let expected = (fix.line_length as usize).saturating_mul(var.yres as usize);
    let max_bytes = if fix.smem_len > 0 {
        expected.min(fix.smem_len as usize)
    } else {
        expected
    };
    let mut remaining = max_bytes;
    let mut buf = [0u8; 32 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len());
        match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                stream.write_all(&buf[..n])?;
                remaining -= n;
            }
            Err(err) => return Err(err),
        }
    }
    stream.flush()
}

fn handle_debug_client(mut stream: TcpStream) {
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut line = String::new();

    while let Ok(n) = reader.read_line(&mut line) {
        if n == 0 {
            break;
        }
        let cmd = line.trim();
        let res = if cmd == "ping" {
            stream.write_all(b"pong\n")
        } else if cmd == "dmesg" {
            let out = read_dmesg_output();
            stream.write_all(out.as_bytes())
        } else if cmd == "health" {
            let out = read_health_report();
            stream.write_all(out.as_bytes())
        } else if cmd == "fb0dump" {
            let _ = stream_fb0_dump(&mut stream);
            break;
        } else if let Some(sh_cmd) = cmd.strip_prefix("sh ") {
            let out = Command::new("/bin/sh")
                .args(["-c", sh_cmd])
                .output()
                .or_else(|_| Command::new("/usr/bin/busybox").args(["sh", "-c", sh_cmd]).output());
            match out {
                Ok(o) => {
                    let _ = stream.write_all(&o.stdout);
                    let _ = stream.write_all(&o.stderr);
                    let code = o.status.code().unwrap_or(-1);
                    stream.write_all(format!("EXIT {code}\n").as_bytes())
                }
                Err(err) => stream.write_all(format!("ERR exec failed: {err}\n").as_bytes()),
            }
        } else if cmd == "reboot-bootloader" {
            let _ = stream.write_all(b"OK rebooting to bootloader\n");
            let _ = stream.flush();
            crate::power::schedule_reboot_with_reason(Some("bootloader".into()));
            break;
        } else if cmd == "reboot-recovery" {
            let _ = stream.write_all(b"OK rebooting to recovery\n");
            let _ = stream.flush();
            crate::power::schedule_reboot_with_reason(Some("recovery".into()));
            break;
        } else if cmd == "quit" || cmd == "exit" {
            break;
        } else if cmd.is_empty() {
            Ok(())
        } else {
            stream.write_all(b"ERR unknown command (use: ping|dmesg|health|fb0dump|reboot-bootloader|reboot-recovery|sh <cmd>)\n")
        };
        if res.is_err() {
            break;
        }
        let _ = stream.flush();
        line.clear();
    }
}

fn spawn_debug_shell(bind_ip: Ipv4Addr, port: u16, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let addr = SocketAddr::from((bind_ip, port));
        let listener = match TcpListener::bind(addr) {
            Ok(l) => l,
            Err(err) => {
                eprintln!("[{SERVICE_NAME}] debug shell bind {addr} failed: {err}");
                return;
            }
        };
        let _ = listener.set_nonblocking(true);
        eprintln!("[{SERVICE_NAME}] debug shell listening on {addr}");

        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _peer)) => {
                    let _ = stream.set_nonblocking(false);
                    thread::spawn(move || handle_debug_client(stream));
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    eprintln!("[{SERVICE_NAME}] debug shell accept error: {err}");
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

fn bring_up_usb(
    board: &BoardConfig,
    status: Arc<Mutex<UsbStatus>>,
    stop: Arc<AtomicBool>,
) {
    if !board.usb.enabled {
        return;
    }

    let gadget_ip: Ipv4Addr = board.usb.gadget_ip.parse().unwrap_or(DEFAULT_GADGET_IP);
    let host_ip: Ipv4Addr = board.usb.host_ip.parse().unwrap_or(DEFAULT_HOST_IP);
    let debug_port = if board.usb.debug_port == 0 {
        DEFAULT_DEBUG_PORT
    } else {
        board.usb.debug_port
    };

    match setup_configfs_gadget(board, &stop) {
        Ok(udc) => {
            if let Ok(mut st) = status.lock() {
                st.gadget_state = "configured".to_string();
                st.udc = Some(udc);
            }
        }
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] gadget setup degraded: {err}");
            if let Ok(mut st) = status.lock() {
                st.gadget_state = "unavailable".to_string();
            }
            return;
        }
    }

    // Wait up to 10s for usb0/rndis0 interface to appear.
    let deadline = Instant::now() + Duration::from_secs(10);
    let iface = loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(name) = find_usb_iface() {
            break name;
        }
        if Instant::now() >= deadline {
            eprintln!("[{SERVICE_NAME}] usb0/rndis0 interface did not appear");
            return;
        }
        thread::sleep(Duration::from_millis(200));
    };

    match configure_interface_ipv4(&iface, gadget_ip, DEFAULT_NETMASK) {
        Ok(()) => {
            eprintln!("[{SERVICE_NAME}] configured {iface} = {gadget_ip}/24 UP");
            if let Ok(mut st) = status.lock() {
                st.gadget_state = "ready".to_string();
                st.interface = Some(iface.clone());
                st.ip_address = Some(gadget_ip.to_string());
                st.debug_port = board.usb.debug_shell.then_some(debug_port);
            }
        }
        Err(err) => {
            eprintln!("[{SERVICE_NAME}] failed to configure {iface}: {err}");
            return;
        }
    }

    spawn_dhcp_server(iface, gadget_ip, host_ip, Arc::clone(&status), Arc::clone(&stop));
    if board.usb.debug_shell {
        spawn_debug_shell(gadget_ip, debug_port, stop);
    }
}

/// Run the `org.redfin.usb` hardware daemon until `stop` is signaled or the bus closes.
pub fn run(opts: &ServiceOptions, board: &BoardConfig, stop: Arc<AtomicBool>) -> Result<(), GonkError> {
    let status = Arc::new(Mutex::new(UsbStatus {
        enabled: board.usb.enabled,
        gadget_state: if board.usb.enabled {
            "initializing".to_string()
        } else {
            "disabled".to_string()
        },
        udc: None,
        interface: None,
        ip_address: None,
        debug_port: None,
        leases: Vec::new(),
    }));

    let bringup_status = Arc::clone(&status);
    let bringup_board = board.clone();
    let bringup_stop = Arc::clone(&stop);
    let req_status = Arc::clone(&status);

    run_service_loop(
        &opts.bus_path,
        SERVICE_NAME,
        &[Capability::USB],
        stop,
        move |_emitter| {
            thread::spawn(move || bring_up_usb(&bringup_board, bringup_status, bringup_stop));
        },
        move |req: &RpcRequest, _emitter: &EventEmitter| {
            let res: Result<Value, RpcError> = match req.method.as_str() {
                "get_status" => match req_status.lock() {
                    Ok(st) => serde_json::to_value(&*st)
                        .map_err(|e| RpcError::internal(format!("serialize UsbStatus: {e}"))),
                    Err(_) => Err(RpcError::internal("usb status lock poisoned")),
                },
                other => Err(RpcError::method_not_found(other)),
            };
            match res {
                Ok(v) => RpcResponse::ok(req.id, v),
                Err(e) => RpcResponse::err(req.id, e),
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_client_packet(msg_type: u8, xid: u32, mac: [u8; 6]) -> Vec<u8> {
        let mut p = vec![0u8; 250];
        p[0] = DHCP_OP_BOOTREQUEST;
        p[1] = 1;
        p[2] = 6;
        p[4..8].copy_from_slice(&xid.to_be_bytes());
        p[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
        p[28..34].copy_from_slice(&mac);
        p[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE);
        p[240] = DHCP_OPT_MSG_TYPE;
        p[241] = 1;
        p[242] = msg_type;
        p[243] = DHCP_OPT_END;
        p
    }

    fn find_option(pkt: &[u8], target: u8) -> Option<Vec<u8>> {
        let mut i = 240;
        while i < pkt.len() {
            let code = pkt[i];
            i += 1;
            if code == 0 {
                continue;
            }
            if code == DHCP_OPT_END {
                return None;
            }
            let len = pkt[i] as usize;
            i += 1;
            if code == target {
                return Some(pkt[i..i + len].to_vec());
            }
            i += len;
        }
        None
    }

    #[test]
    fn test_dhcp_discover_and_request_without_gateway() {
        let mac = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        let disc = make_client_packet(DHCP_MSG_DISCOVER, 0x1234_5678, mac);
        let (req, rtype, offer) =
            build_dhcp_response(&disc, DEFAULT_HOST_IP, DEFAULT_GADGET_IP, DEFAULT_NETMASK)
                .expect("should produce DHCPOFFER");
        assert_eq!(req.xid, 0x1234_5678);
        assert_eq!(req.mac_string(), "02:aa:bb:cc:dd:ee");
        assert_eq!(rtype, DHCP_MSG_OFFER);
        assert_eq!(&offer[16..20], &DEFAULT_HOST_IP.octets());
        assert_eq!(&offer[20..24], &DEFAULT_GADGET_IP.octets());
        assert_eq!(find_option(&offer, DHCP_OPT_MSG_TYPE), Some(vec![DHCP_MSG_OFFER]));
        assert_eq!(find_option(&offer, DHCP_OPT_SUBNET_MASK), Some(vec![255, 255, 255, 0]));
        assert_eq!(find_option(&offer, DHCP_OPT_SERVER_ID), Some(vec![172, 16, 42, 1]));
        // Critical invariant: no default router (3) or DNS (6) options!
        assert_eq!(find_option(&offer, 3), None);
        assert_eq!(find_option(&offer, 6), None);

        let req_pkt = make_client_packet(DHCP_MSG_REQUEST, 0x1234_5678, mac);
        let (_, ack_type, ack) =
            build_dhcp_response(&req_pkt, DEFAULT_HOST_IP, DEFAULT_GADGET_IP, DEFAULT_NETMASK)
                .expect("should produce DHCPACK");
        assert_eq!(ack_type, DHCP_MSG_ACK);
        assert_eq!(find_option(&ack, DHCP_OPT_MSG_TYPE), Some(vec![DHCP_MSG_ACK]));
        assert_eq!(find_option(&ack, 3), None);
    }

    #[test]
    fn test_dhcp_rejects_invalid_packets() {
        assert!(parse_dhcp_request(&[0u8; 100]).is_none());
        let mut bad = make_client_packet(DHCP_MSG_DISCOVER, 1, [1; 6]);
        bad[236] = 0; // corrupt magic cookie
        assert!(parse_dhcp_request(&bad).is_none());
    }
}
