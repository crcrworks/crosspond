//! A headless check that the host's RFB reader really reads a machine's
//! display: connect to a loopback port, take one frame, write it as a PNG.
//!
//! This is the spike's step (a) and (c) as an executable, so a change to
//! [`zeron_desktop::rfb`] is checked against a real smolvm rather than a mock:
//!
//! ```sh
//! SMOLVM_DISPLAY=1280x800 SMOLVM_VNC=127.0.0.1:5903 \
//!   smolvm machine run --detach --name check --gpu --image <desktop image> -- /bin/sh -c '…'
//! cargo run -p zeron-desktop --example shot -- 127.0.0.1:5903 /tmp/shot.png
//! ```

fn main() {
    let mut args = std::env::args().skip(1);
    let address = args.next().unwrap_or_else(|| "127.0.0.1:5900".to_owned());
    let out = args.next().unwrap_or_else(|| "shot.png".to_owned());
    let mut client = match zeron_desktop::RfbClient::connect(address.as_str()) {
        Ok(client) => client,
        Err(err) => {
            eprintln!("connect {address}: {err}");
            std::process::exit(1);
        }
    };
    println!("display {}x{}", client.width, client.height);
    let frame = match client.screenshot() {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("screenshot: {err}");
            std::process::exit(1);
        }
    };
    let png = match zeron_desktop::to_png(&frame) {
        Ok(png) => png,
        Err(err) => {
            eprintln!("png: {err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = std::fs::write(&out, &png) {
        eprintln!("write {out}: {err}");
        std::process::exit(1);
    }
    // Whether the frame has more than one colour: a listening port and an RFB
    // banner neither proves a frame was ever presented.
    let first = frame.pixel(0, 0);
    let varied = (0..frame.height).step_by(37).any(|y| {
        (0..frame.width)
            .step_by(53)
            .any(|x| frame.pixel(x, y) != first)
    });
    println!(
        "wrote {out} ({} bytes, {}×{}, varied: {varied})",
        png.len(),
        frame.width,
        frame.height
    );
}
