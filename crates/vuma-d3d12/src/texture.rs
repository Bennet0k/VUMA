// SPDX-License-Identifier: MPL-2.0

use crate::{invalid_reply, run_worker_with_reply_limit};
use std::{io, path::Path};
use vuma_core::texture::{Rect, Rgba8Layout};

pub struct Completed {
    pub debug_layer: bool,
    pub row_pitch: usize,
    pub verified_bytes: usize,
    pub patched: Vec<u8>,
}

/// Verify a round trip and a subsequent rectangular update to the same texture.
pub fn execute(
    worker: &Path,
    layout: Rgba8Layout,
    rect: Rect,
    initial: &[u8],
    replacement: &[u8],
) -> io::Result<Completed> {
    let len = layout.packed_len();
    if layout.width() > 256
        || layout.height() > 256
        || initial.len() != len
        || replacement.len() != len
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid RGBA8 transfer size",
        ));
    }
    let mut expected = initial.to_vec();
    layout
        .patch_packed(&mut expected, replacement, rect)
        .map_err(io::Error::other)?;
    let args = [
        layout.width(),
        layout.height(),
        rect.x,
        rect.y,
        rect.width,
        rect.height,
    ]
    .map(|value| value.to_string());
    let payload = [initial, replacement].concat();
    let reply = run_worker_with_reply_limit(worker, args, &payload, payload.len() as u64 + 128)?;
    let mut fields = reply.splitn(3, |&byte| byte == b'\n');
    if fields.next() != Some(b"VUMA-TEXTURE/1".as_slice()) {
        return Err(invalid_reply());
    }
    let header = std::str::from_utf8(fields.next().ok_or_else(invalid_reply)?)
        .map_err(|_| invalid_reply())?;
    let fields_text: Vec<_> = header.split_ascii_whitespace().collect();
    let [debug, pitch, "1"] = fields_text.as_slice() else {
        return Err(invalid_reply());
    };
    let debug_layer = match *debug {
        "0" => false,
        "1" => true,
        _ => return Err(invalid_reply()),
    };
    let row_pitch = pitch.parse::<usize>().map_err(|_| invalid_reply())?;
    let output = fields.next().ok_or_else(invalid_reply)?;
    if row_pitch != layout.row_bytes().next_multiple_of(256)
        || output.len() != payload.len()
        || &output[..len] != initial
        || output[len..] != expected
    {
        return Err(invalid_reply());
    }
    Ok(Completed {
        debug_layer,
        row_pitch,
        verified_bytes: output.len(),
        patched: output[len..].to_vec(),
    })
}
