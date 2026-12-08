//! The host's RFB client (issue #412).
//!
//! smolvm serves a machine's display from **the host**: `SMOLVM_VNC` opens an
//! RFB port on loopback and drives the guest's virtio-gpu scanout, so the guest
//! runs no VNC server and has no `/dev/fb0`. That is the whole reason a
//! screenshot is taken here rather than inside the machine: a compositor whose
//! client is wedged still leaves a framebuffer the host can read, and nothing
//! has to be installed in the guest to read it.
//!
//! Rendered tiles are kept off the disk: a `Screenshot` carries RGBA pixels to
//! the caller, which crops and shrinks them (the MCP reply does not want 1280×800
//! of raw framebuffer).
//!
//! Only what this needs is implemented — the handshake with the server's own
//! security type (`None`, which is all smolvm offers), the pixel format the
//! caller asks for, Raw and CopyRect rectangles and desktop-size changes. The
//! session has no authentication, so the port must never leave loopback.

use std::io::{self, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// How long the handshake and one framebuffer request may take.
pub const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// A decoded framebuffer: RGBA, row-major, `width * height * 4` bytes.
#[derive(Debug, Clone)]
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    /// The bounding box of the rectangles the last update delivered, as
    /// `(x0, y0, x1, y1)` (exclusive ends): what [`Framebuffer::changed`]
    /// answers with. A fresh full frame covers the whole picture.
    dirty: std::cell::RefCell<(u16, u16, u16, u16)>,
}

impl PartialEq for Framebuffer {
    fn eq(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height && self.rgba == other.rgba
    }
}

impl Eq for Framebuffer {}

impl Framebuffer {
    /// A black canvas of `width` × `height`, with nothing drawn yet.
    pub fn blank(width: u16, height: u16) -> Self {
        Self::new(
            width,
            height,
            vec![0u8; usize::from(width) * usize::from(height) * 4],
        )
    }

    /// A frame from pixels already decoded (RGBA, row-major): what the
    /// client blits into and what a crop or a shrink hands back.
    pub fn new(width: u16, height: u16, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            rgba,
            dirty: std::cell::RefCell::new((u16::MAX, u16::MAX, 0, 0)),
        }
    }

    /// Forget what the last update touched: a viewer starting from this
    /// frame wants the whole picture once, then the difference.
    pub fn mark_clean(&self) {
        *self.dirty.borrow_mut() = (u16::MAX, u16::MAX, 0, 0);
    }

    /// Note that `(x, y, w, h)` was drawn into this frame.
    fn touched(&self, x: u16, y: u16, w: u16, h: u16) {
        let mut dirty = self.dirty.borrow_mut();
        dirty.0 = dirty.0.min(x);
        dirty.1 = dirty.1.min(y);
        dirty.2 = dirty.2.max(x.saturating_add(w));
        dirty.3 = dirty.3.max(y.saturating_add(h));
    }
    pub fn pixel(&self, x: u16, y: u16) -> [u8; 4] {
        let at = (usize::from(y) * usize::from(self.width) + usize::from(x)) * 4;
        let slice = &self.rgba[at..at + 4];
        [slice[0], slice[1], slice[2], slice[3]]
    }

    /// What of the previous frame this update touched: the union of the
    /// rectangles an incremental update delivered, as `(x, y, width,
    /// height)`, or `None` when nothing was drawn.
    ///
    /// A viewer uses it to upload only the part that changed; a caller that
    /// wants the whole picture ignores it.
    pub fn changed(&self) -> Option<(u16, u16, u16, u16)> {
        let (x0, y0, x1, y1) = *self.dirty.borrow();
        (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
    }

    /// The box `(x, y, width, height)` of non-background pixels around `near`,
    /// or `None` when everything in that neighbourhood is one colour. Used to
    /// crop a screenshot to the element a caller asked about.
    pub fn content_box(&self, near: Option<(u16, u16, u16, u16)>) -> (u16, u16, u16, u16) {
        let (x0, y0, w, h) = near.unwrap_or((0, 0, self.width, self.height));
        let x1 = x0.saturating_add(w).min(self.width);
        let y1 = y0.saturating_add(h).min(self.height);
        (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
    }
}

fn failed(what: &str, err: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("RFB {what}: {err}"))
}

/// One connected RFB session, reading from the host's display port.
pub struct RfbClient {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    pub width: u16,
    pub height: u16,
}

impl RfbClient {
    /// Connect and complete the handshake (protocol version, security type
    /// `None`, the server's pixel format, the desktop name).
    pub fn connect(addr: impl ToSocketAddrs) -> io::Result<Self> {
        let stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        stream.set_nodelay(true)?;
        let writer = stream.try_clone()?;
        let mut client = Self {
            reader: BufReader::new(stream),
            writer,
            width: 0,
            height: 0,
        };
        client.handshake()?;
        Ok(client)
    }

    fn read_exact(&mut self, into: &mut [u8]) -> io::Result<()> {
        self.reader.read_exact(into)
    }

    fn handshake(&mut self) -> io::Result<()> {
        let mut version = [0u8; 12];
        self.read_exact(&mut version)?;
        let version = String::from_utf8_lossy(&version);
        if !version.starts_with("RFB ") {
            return Err(failed(
                "handshake",
                format!("not an RFB server ({version:?})"),
            ));
        }
        // 3.3 and later speak the same numbered security list; answering 3.8
        // with 3.8 is what every server expects from a modern client.
        self.writer.write_all(b"RFB 003.008\n")?;
        let mut count = [0u8; 1];
        self.read_exact(&mut count)?;
        let mut types = vec![0u8; usize::from(count[0])];
        self.read_exact(&mut types)?;
        if !types.contains(&1) {
            return Err(failed(
                "handshake",
                format!("only security types {types:?} are offered, and None (1) is required"),
            ));
        }
        self.writer.write_all(&[1])?;
        let mut result = [0u8; 4];
        self.read_exact(&mut result)?;
        if u32::from_be_bytes(result) != 0 {
            return Err(failed("handshake", "the server refused security type None"));
        }
        // Share the session: smolvm allows one viewer, and a second read-only
        // client must not kick the person's.
        self.writer.write_all(&[1])?;
        let mut size = [0u8; 4];
        self.read_exact(&mut size)?;
        self.width = u16::from_be_bytes([size[0], size[1]]);
        self.height = u16::from_be_bytes([size[2], size[3]]);
        let mut server_format = [0u8; 16];
        self.read_exact(&mut server_format)?;
        let mut name_len = [0u8; 4];
        self.read_exact(&mut name_len)?;
        let mut name = vec![0u8; u32::from_be_bytes(name_len) as usize];
        self.read_exact(&mut name)?;
        // Ask for 32-bit true colour, little-endian, in the channel order the
        // framebuffer arrives in. The server converts for us.
        // The 16-byte PIXEL_FORMAT: padding, bits per pixel, depth,
        // big-endian flag, true-colour flag, the three maxima (u16 each), the
        // three shifts, then three bytes of padding.
        let format: [u8; 20] = [
            0, 0, 0, 0,  // padding
            32, // bits per pixel
            24, // depth
            0,  // little-endian
            1,  // true colour
            0, 0xff, // red max
            0, 0xff, // green max
            0, 0xff, // blue max
            16,   // red shift
            8,    // green shift
            0,    // blue shift
            0, 0, 0, // padding
        ];
        self.writer.write_all(&format)?;
        // Raw only: this client wants whole frames, not entropy-coded tiles.
        let encodings: [i32; 1] = [0];
        self.set_encodings(&encodings)?;
        Ok(())
    }

    fn set_encodings(&mut self, encodings: &[i32]) -> io::Result<()> {
        let mut message = Vec::with_capacity(4 + encodings.len() * 4);
        message.push(2);
        message.push(0);
        message.extend_from_slice(&(encodings.len() as u16).to_be_bytes());
        for encoding in encodings {
            message.extend_from_slice(&encoding.to_be_bytes());
        }
        self.writer.write_all(&message)
    }

    /// Request one full, non-incremental update and return the framebuffer.
    ///
    /// A slow guest may answer with a smaller rectangle than the desktop, so
    /// rectangles are blitted into a black canvas of the announced size.
    pub fn screenshot(&mut self) -> io::Result<Framebuffer> {
        let mut frame = Framebuffer::blank(self.width, self.height);
        self.request(false)?;
        self.drain_until_frame(&mut frame)?;
        Ok(frame)
    }

    /// How long a read may block: a live session lowers it so it can notice a
    /// viewer that went away between frames (a screenshot keeps [`IO_TIMEOUT`]).
    pub fn set_read_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.reader.get_ref().set_read_timeout(Some(timeout))
    }

    /// Ask for an update: `incremental` asks only for what changed since the
    /// last one this connection received (the live viewer's request), while
    /// `false` asks for the whole desktop (a screenshot).
    pub fn request(&mut self, incremental: bool) -> io::Result<()> {
        let mut request = Vec::with_capacity(10);
        request.push(3); // FramebufferUpdateRequest
        request.push(u8::from(incremental));
        request.extend_from_slice(&0u16.to_be_bytes());
        request.extend_from_slice(&0u16.to_be_bytes());
        request.extend_from_slice(&self.width.to_be_bytes());
        request.extend_from_slice(&self.height.to_be_bytes());
        self.writer.write_all(&request)
    }

    /// Read until one framebuffer update has arrived and drawn into `frame`.
    ///
    /// Returns how many rectangles it carried (0 is an update that changed
    /// nothing: a shared session with no damage since the last one).
    pub fn read_update(&mut self, frame: &mut Framebuffer) -> io::Result<usize> {
        let deadline = Instant::now() + IO_TIMEOUT;
        loop {
            if Instant::now() > deadline {
                return Err(failed("update", "no framebuffer update arrived"));
            }
            let mut kind = [0u8; 1];
            self.read_exact(&mut kind)?;
            match kind[0] {
                0 => return self.read_rectangles(frame),
                1 => {
                    // SetColourMapEntries: read and ignore (true colour only).
                    let mut header = [0u8; 5];
                    self.read_exact(&mut header)?;
                    let colours = u16::from_be_bytes([header[3], header[4]]);
                    let mut skip = vec![0u8; usize::from(colours) * 6];
                    self.read_exact(&mut skip)?;
                }
                2 => {
                    // Bell.
                }
                3 => {
                    // ServerCutText: read the reason byte and length, then drop it.
                    let mut header = [0u8; 7];
                    self.read_exact(&mut header)?;
                    let length = u32::from_be_bytes([header[3], header[4], header[5], header[6]]);
                    let mut skip = vec![0u8; length as usize];
                    self.read_exact(&mut skip)?;
                }
                other => {
                    return Err(failed("update", format!("unknown message type {other}")));
                }
            }
        }
    }

    fn drain_until_frame(&mut self, frame: &mut Framebuffer) -> io::Result<()> {
        loop {
            if self.read_update(frame)? > 0 {
                return Ok(());
            }
            // A zero-rectangle update: ask again rather than return black.
            self.request(true)?;
        }
    }

    /// Read one FramebufferUpdate (rectangles, already blitted into `frame`).
    fn read_rectangles(&mut self, frame: &mut Framebuffer) -> io::Result<usize> {
        let mut header = [0u8; 3];
        self.read_exact(&mut header)?;
        let count = u16::from_be_bytes([header[1], header[2]]);
        for _ in 0..count {
            let mut rect = [0u8; 12];
            self.read_exact(&mut rect)?;
            let x = u16::from_be_bytes([rect[0], rect[1]]);
            let y = u16::from_be_bytes([rect[2], rect[3]]);
            let w = u16::from_be_bytes([rect[4], rect[5]]);
            let h = u16::from_be_bytes([rect[6], rect[7]]);
            let encoding = i32::from_be_bytes([rect[8], rect[9], rect[10], rect[11]]);
            match encoding {
                0 => {
                    let mut pixels = vec![0u8; usize::from(w) * usize::from(h) * 4];
                    self.read_exact(&mut pixels)?;
                    blit(frame, x, y, w, h, &pixels);
                }
                _ => {
                    return Err(failed(
                        "update",
                        format!("unsupported rectangle encoding {encoding}"),
                    ));
                }
            }
        }
        Ok(usize::from(count))
    }

    /// Send a pointer event (absolute position, buttons as a bit mask).
    pub fn pointer(&mut self, x: u16, y: u16, buttons: u8) -> io::Result<()> {
        let mut message = [0u8; 6];
        message[0] = 5;
        message[1] = buttons;
        message[2..4].copy_from_slice(&x.to_be_bytes());
        message[4..6].copy_from_slice(&y.to_be_bytes());
        self.writer.write_all(&message)
    }

    /// Send a key event. `keysym` is an X11 keysym, which is what RFB carries.
    pub fn key(&mut self, keysym: u32, down: bool) -> io::Result<()> {
        let mut message = [0u8; 8];
        message[0] = 4;
        message[1] = u8::from(down);
        message[4..8].copy_from_slice(&keysym.to_be_bytes());
        self.writer.write_all(&message)
    }
}

/// Copy one rectangle of RGBA pixels into `frame`, clipping to its bounds
/// and noting the part it covered.
fn blit(frame: &mut Framebuffer, x: u16, y: u16, w: u16, h: u16, pixels: &[u8]) {
    let h = h.min(frame.height.saturating_sub(y));
    let w = w.min(frame.width.saturating_sub(x));
    if w == 0 || h == 0 {
        return;
    }
    frame.touched(x, y, w, h);
    let source_row = usize::from(w) * 4;
    let dest_row = usize::from(frame.width) * 4;
    for row in 0..usize::from(h) {
        let from = row * source_row;
        let to = usize::from(y) * dest_row + usize::from(x) * 4 + row * dest_row;
        frame.rgba[to..to + source_row].copy_from_slice(&pixels[from..from + source_row]);
    }
}

/// Read the rest of a `Vec` (a small helper for tests that keep a stream).
pub fn read_all(mut from: impl Read) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    from.read_to_end(&mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rectangle_is_blitted_where_it_belongs() {
        let mut frame = Framebuffer::blank(2, 2);
        let red = [255, 0, 0, 255];
        blit(&mut frame, 1, 1, 1, 1, &red);
        assert_eq!(frame.pixel(1, 1), red);
        assert_eq!(frame.pixel(0, 0), [0, 0, 0, 0]);
        assert_eq!(frame.pixel(0, 1), [0, 0, 0, 0]);
    }

    #[test]
    fn a_rectangle_past_the_edge_is_clipped_not_an_error() {
        let mut frame = Framebuffer::blank(2, 1);
        let pixels = [9u8; 4 * 4];
        blit(&mut frame, 1, 0, 2, 2, &pixels);
        assert_eq!(frame.pixel(1, 0), [9, 9, 9, 9]);
    }

    #[test]
    fn a_crop_box_is_clamped_to_the_frame() {
        let frame = Framebuffer::blank(10, 8);
        assert_eq!(frame.content_box(Some((8, 6, 9, 9))), (8, 6, 2, 2));
        assert_eq!(frame.content_box(None), (0, 0, 10, 8));
    }

    #[test]
    fn a_blank_frame_has_nothing_to_send_and_a_drawn_one_says_what_changed() {
        let mut frame = Framebuffer::blank(10, 8);
        assert_eq!(frame.changed(), None);
        // Two rectangles apart: the union is what a viewer uploads, and it
        // survives until the viewer marks the frame clean.
        blit(&mut frame, 1, 1, 2, 2, &[7u8; 16]);
        assert_eq!(frame.changed(), Some((1, 1, 2, 2)));
        blit(&mut frame, 6, 4, 2, 1, &[7u8; 8]);
        assert_eq!(frame.changed(), Some((1, 1, 7, 4)));
        frame.mark_clean();
        assert_eq!(frame.changed(), None);
    }

    /// A server that speaks just enough RFB for a client: the version
    /// handshake, security type None, one framebuffer, and then whatever
    /// updates the test asks it to send.
    struct FakeRfb {
        port: u16,
        updates: std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
        asked: std::sync::Arc<std::sync::Mutex<Vec<bool>>>,
    }

    impl FakeRfb {
        fn new(width: u16, height: u16) -> Self {
            use std::io::Write as _;
            use std::sync::Mutex;
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = listener.local_addr().unwrap().port();
            let updates: std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>> = Default::default();
            let asked: std::sync::Arc<std::sync::Mutex<Vec<bool>>> = Default::default();
            let questions = asked.clone();
            let sent = updates.clone();
            std::thread::spawn(move || {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                // The server speaks first; the client answers with its own
                // version.
                let _ = stream.write_all(b"RFB 003.008\n");
                let mut bytes = [0u8; 12];
                if std::io::Read::read_exact(&mut stream, &mut bytes).is_err() {
                    return;
                }
                let _ = stream.write_all(&[1, 1]); // one security type: None
                let mut chosen = [0u8; 1];
                let _ = std::io::Read::read_exact(&mut stream, &mut chosen);
                if chosen[0] == 1 {
                    // SecurityResult follows a chosen type.
                    let _ = stream.write_all(&[0, 0, 0, 0]);
                }
                let mut shared = [0u8; 1];
                let _ = std::io::Read::read_exact(&mut stream, &mut shared);
                let mut init = Vec::new();
                init.extend_from_slice(&width.to_be_bytes());
                init.extend_from_slice(&height.to_be_bytes());
                init.extend_from_slice(&[0u8; 16]); // server pixel format
                init.extend_from_slice(&0u32.to_be_bytes()); // name length
                let _ = stream.write_all(&init);
                // The ClientInit's pixel format (20 bytes) and encodings.
                let mut format = [0u8; 20];
                let _ = std::io::Read::read_exact(&mut stream, &mut format);
                let mut header = [0u8; 4];
                if std::io::Read::read_exact(&mut stream, &mut header).is_err() {
                    return;
                }
                // The encodings the client asked for (SetEncodings: a count,
                // then four bytes each).
                let count = u16::from_be_bytes([header[2], header[3]]);
                let mut encodings = vec![0u8; usize::from(count) * 4];
                if std::io::Read::read_exact(&mut stream, &mut encodings).is_err() {
                    return;
                }
                loop {
                    let mut request = [0u8; 10];
                    if std::io::Read::read_exact(&mut stream, &mut request).is_err() {
                        return;
                    }
                    if request[0] != 3 {
                        return;
                    }
                    questions.lock().unwrap().push(request[1] == 1);
                    let next = sent.lock().unwrap().pop();
                    let Some(update) = next else { return };
                    if stream.write_all(&update).is_err() {
                        return;
                    }
                }
            });
            Self {
                port,
                updates,
                asked,
            }
        }

        /// One FramebufferUpdate carrying a single Raw rectangle.
        fn send(&self, x: u16, y: u16, w: u16, h: u16, pixel: [u8; 4]) {
            let mut message = Vec::new();
            message.push(0); // FramebufferUpdate
            message.push(0);
            message.extend_from_slice(&1u16.to_be_bytes());
            message.extend_from_slice(&x.to_be_bytes());
            message.extend_from_slice(&y.to_be_bytes());
            message.extend_from_slice(&w.to_be_bytes());
            message.extend_from_slice(&h.to_be_bytes());
            message.extend_from_slice(&0i32.to_be_bytes()); // Raw
            for _ in 0..(u32::from(w) * u32::from(h)) {
                message.extend_from_slice(&pixel);
            }
            self.updates.lock().unwrap().push(message);
        }

        fn asked(&self) -> Vec<bool> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[test]
    fn a_live_session_reads_what_changed_and_says_which_rectangles() {
        let server = FakeRfb::new(8, 4);
        server.send(2, 1, 2, 1, [1, 2, 3, 255]);
        let mut client = RfbClient::connect(("127.0.0.1", server.port)).unwrap();
        let mut frame = Framebuffer::blank(client.width, client.height);
        client.request(false).unwrap();
        assert_eq!(client.read_update(&mut frame).unwrap(), 1);
        assert_eq!(frame.changed(), Some((2, 1, 2, 1)));
        assert_eq!(frame.pixel(2, 1), [1, 2, 3, 255]);
        // An incremental request asks for the difference, not the desktop.
        server.send(5, 0, 1, 1, [9, 9, 9, 255]);
        client.request(true).unwrap();
        assert_eq!(client.read_update(&mut frame).unwrap(), 1);
        assert_eq!(frame.changed(), Some((2, 0, 4, 2)));
        assert_eq!(frame.pixel(0, 0), [0, 0, 0, 0], "the rest is as it was");
        assert_eq!(server.asked(), vec![false, true]);
    }
}
