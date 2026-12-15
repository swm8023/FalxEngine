use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::TcpStream,
    time::Duration,
};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_WS_PAYLOAD: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WsFrame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

pub struct WsStream {
    stream: TcpStream,
    buf: Vec<u8>,
    is_client: bool,
    mask_seed: u32,
}

impl WsStream {
    pub fn accept_from_headers(
        mut stream: TcpStream,
        headers: &HashMap<String, String>,
        leftover: Vec<u8>,
    ) -> io::Result<Self> {
        let key = headers
            .get("sec-websocket-key")
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Sec-WebSocket-Key"))?;
        let accept = compute_accept_key(key.trim());
        let response = format!(
            "HTTP/1.1 101 Switching Protocols\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(response.as_bytes())?;
        stream.flush()?;
        Ok(Self {
            stream,
            buf: leftover,
            is_client: false,
            mask_seed: 0x1357_9bdf,
        })
    }

    pub fn connect(addr: &str, host_header: &str, path: &str) -> io::Result<Self> {
        let mut stream = TcpStream::connect(addr)?;
        let _ = stream.set_nodelay(true);
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let expected_accept = compute_accept_key(key);
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host_header}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        let mut buf = Vec::new();
        let header_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if buf.len() > 16 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "websocket handshake header too large",
                ));
            }
            let mut tmp = [0_u8; 1024];
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "websocket handshake closed",
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let header_text = std::str::from_utf8(&buf[..header_end])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 in handshake"))?;
        let mut lines = header_text.split("\r\n");
        let status = lines.next().unwrap_or("");
        if !status.contains(" 101 ") {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                format!("websocket upgrade rejected: {status}"),
            ));
        }
        let mut accept_ok = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                && v.trim() == expected_accept
            {
                accept_ok = true;
            }
        }
        if !accept_ok {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid Sec-WebSocket-Accept",
            ));
        }
        let leftover = buf.split_off(header_end + 4);
        Ok(Self {
            stream,
            buf: leftover,
            is_client: true,
            mask_seed: 0x2468_ace1,
        })
    }

    pub fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(dur)
    }

    pub fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        self.stream.set_write_timeout(dur)
    }

    pub fn clone_writer(&self) -> io::Result<WsWriter> {
        Ok(WsWriter {
            stream: self.stream.try_clone()?,
            is_client: self.is_client,
            mask_seed: self.mask_seed ^ 0x9e37_79b9,
        })
    }

    fn read_exact_buffered(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() < n {
            let mut tmp = [0_u8; 4096];
            let read = self.stream.read(&mut tmp)?;
            if read == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "eof"));
            }
            self.buf.extend_from_slice(&tmp[..read]);
        }
        let tail = self.buf.split_off(n);
        let head = std::mem::replace(&mut self.buf, tail);
        Ok(head)
    }

    pub fn read_frame(&mut self) -> io::Result<Option<WsFrame>> {
        let mut assembled_opcode: Option<u8> = None;
        let mut assembled_data: Vec<u8> = Vec::new();

        loop {
            let hdr = match self.read_exact_buffered(2) {
                Ok(h) => h,
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e),
            };
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let mut len = u64::from(hdr[1] & 0x7f);
            if len == 126 {
                let ext = self.read_exact_buffered(2)?;
                len = u64::from(u16::from_be_bytes([ext[0], ext[1]]));
            } else if len == 127 {
                let ext = self.read_exact_buffered(8)?;
                len = u64::from_be_bytes(ext.try_into().unwrap());
            }
            if len as usize > MAX_WS_PAYLOAD {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "websocket payload exceeds limit",
                ));
            }
            let mask = if masked {
                let m = self.read_exact_buffered(4)?;
                Some([m[0], m[1], m[2], m[3]])
            } else {
                None
            };
            let mut payload = if len > 0 {
                self.read_exact_buffered(len as usize)?
            } else {
                Vec::new()
            };
            if let Some(m) = mask {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }

            match opcode {
                0x8 => {
                    let _ = self.send_close();
                    return Ok(Some(WsFrame::Close));
                }
                0x9 => {
                    let _ = self.send_pong(&payload);
                    return Ok(Some(WsFrame::Ping(payload)));
                }
                0xa => return Ok(Some(WsFrame::Pong(payload))),
                0x1 | 0x2 => {
                    if fin && assembled_opcode.is_none() {
                        return if opcode == 0x1 {
                            let s = String::from_utf8(payload).map_err(|_| {
                                io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 text frame")
                            })?;
                            Ok(Some(WsFrame::Text(s)))
                        } else {
                            Ok(Some(WsFrame::Binary(payload)))
                        };
                    }
                    assembled_opcode = Some(opcode);
                    assembled_data.extend_from_slice(&payload);
                    if fin {
                        let op = assembled_opcode.take().unwrap();
                        let data = std::mem::take(&mut assembled_data);
                        return if op == 0x1 {
                            let s = String::from_utf8(data).map_err(|_| {
                                io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 text frame")
                            })?;
                            Ok(Some(WsFrame::Text(s)))
                        } else {
                            Ok(Some(WsFrame::Binary(data)))
                        };
                    }
                }
                0x0 => {
                    if assembled_opcode.is_none() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unexpected websocket continuation frame",
                        ));
                    }
                    if assembled_data.len() + payload.len() > MAX_WS_PAYLOAD {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "fragmented websocket payload exceeds limit",
                        ));
                    }
                    assembled_data.extend_from_slice(&payload);
                    if fin {
                        let op = assembled_opcode.take().unwrap();
                        let data = std::mem::take(&mut assembled_data);
                        return if op == 0x1 {
                            let s = String::from_utf8(data).map_err(|_| {
                                io::Error::new(io::ErrorKind::InvalidData, "invalid utf8 text frame")
                            })?;
                            Ok(Some(WsFrame::Text(s)))
                        } else {
                            Ok(Some(WsFrame::Binary(data)))
                        };
                    }
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported websocket opcode {opcode}"),
                    ));
                }
            }
        }
    }

    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        write_frame(&mut self.stream, 0x1, text.as_bytes(), self.is_client, &mut self.mask_seed)
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0x2, payload, self.is_client, &mut self.mask_seed)
    }

    pub fn send_pong(&mut self, payload: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0xa, payload, self.is_client, &mut self.mask_seed)
    }

    pub fn send_close(&mut self) -> io::Result<()> {
        write_frame(&mut self.stream, 0x8, &[], self.is_client, &mut self.mask_seed)
    }
}

pub struct WsWriter {
    stream: TcpStream,
    is_client: bool,
    mask_seed: u32,
}

impl WsWriter {
    pub fn send_text(&mut self, text: &str) -> io::Result<()> {
        write_frame(&mut self.stream, 0x1, text.as_bytes(), self.is_client, &mut self.mask_seed)
    }

    pub fn send_binary(&mut self, payload: &[u8]) -> io::Result<()> {
        write_frame(&mut self.stream, 0x2, payload, self.is_client, &mut self.mask_seed)
    }

    pub fn send_close(&mut self) -> io::Result<()> {
        write_frame(&mut self.stream, 0x8, &[], self.is_client, &mut self.mask_seed)
    }
}

fn write_frame(
    stream: &mut TcpStream,
    opcode: u8,
    payload: &[u8],
    mask_payload: bool,
    mask_seed: &mut u32,
) -> io::Result<()> {
    let mut header = Vec::with_capacity(14);
    header.push(0x80 | (opcode & 0x0f));
    let mask_bit = if mask_payload { 0x80_u8 } else { 0 };
    let len = payload.len();
    if len < 126 {
        header.push(mask_bit | (len as u8));
    } else if len <= u16::MAX as usize {
        header.push(mask_bit | 126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(mask_bit | 127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask_payload {
        *mask_seed = mask_seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mask = mask_seed.to_be_bytes();
        header.extend_from_slice(&mask);
        stream.write_all(&header)?;
        let mut masked = Vec::with_capacity(len);
        for (i, &b) in payload.iter().enumerate() {
            masked.push(b ^ mask[i & 3]);
        }
        stream.write_all(&masked)?;
    } else {
        stream.write_all(&header)?;
        if !payload.is_empty() {
            stream.write_all(payload)?;
        }
    }
    stream.flush()
}

pub fn compute_accept_key(sec_websocket_key: &str) -> String {
    let mut input = Vec::with_capacity(sec_websocket_key.len() + WS_GUID.len());
    input.extend_from_slice(sec_websocket_key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    let digest = sha1(&input);
    base64_encode(&digest)
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0_u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC_u32),
                _ => (b ^ c ^ d, 0xCA62C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0_u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn rfc6455_accept_key_matches_spec_vector() {
        // RFC 6455 Section 1.3 canonical test vector
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn websocket_server_and_client_exchange_text_and_large_binary_frames() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req_buf = Vec::new();
            let end = loop {
                if let Some(p) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break p;
                }
                let mut b = [0_u8; 512];
                let n = stream.read(&mut b).unwrap();
                req_buf.extend_from_slice(&b[..n]);
            };
            let text = std::str::from_utf8(&req_buf[..end]).unwrap();
            let mut headers = HashMap::new();
            for line in text.split("\r\n").skip(1) {
                if let Some((k, v)) = line.split_once(':') {
                    headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                }
            }
            let leftover = req_buf.split_off(end + 4);
            let mut ws = WsStream::accept_from_headers(stream, &headers, leftover).unwrap();
            let f1 = ws.read_frame().unwrap().unwrap();
            assert_eq!(f1, WsFrame::Text("hello".into()));
            let f2 = ws.read_frame().unwrap().unwrap();
            let WsFrame::Binary(payload) = f2 else {
                panic!("expected binary frame");
            };
            assert_eq!(payload.len(), 70_000);
            ws.send_binary(&payload).unwrap();
            ws.send_text("done").unwrap();
        });

        let mut client =
            WsStream::connect(&addr.to_string(), &addr.to_string(), "/api/profiler/ws").unwrap();
        client.send_text("hello").unwrap();
        let large: Vec<u8> = (0..70_000).map(|i| (i % 251) as u8).collect();
        client.send_binary(&large).unwrap();
        assert_eq!(client.read_frame().unwrap().unwrap(), WsFrame::Binary(large));
        assert_eq!(
            client.read_frame().unwrap().unwrap(),
            WsFrame::Text("done".into())
        );
        client.send_close().unwrap();
        srv.join().unwrap();
    }
}
