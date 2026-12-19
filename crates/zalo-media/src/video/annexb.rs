//! H.264 Annex-B NAL parser and RTP fragment packetizer.

/// Split H.264 Annex-B byte stream into NAL units (preserving 3/4-byte start codes).
#[derive(Default)]
pub struct AnnexBParser {
    buf: Vec<u8>,
}

fn start_positions(buf: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            let start = if i > 0 && buf[i - 1] == 0 { i - 1 } else { i };
            out.push(start);
            i = start + 3;
        } else {
            i += 1;
        }
    }
    out
}

impl AnnexBParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append data and return completed NALs (each NAL includes start code + payload).
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(data);
        let starts = start_positions(&self.buf);
        let mut out = Vec::new();
        if starts.len() < 2 {
            // Cap buffer if ffmpeg fails to emit a start code (prevent OOM).
            if self.buf.len() > 8 * 1024 * 1024 {
                self.buf.clear();
            }
            return out;
        }
        let last = *starts.last().unwrap();
        let mut prev = starts[0];
        for &s in &starts[1..] {
            out.push(self.buf[prev..s].to_vec());
            prev = s;
        }
        self.buf.drain(..last);
        out
    }

    /// Flush the final NAL when the stream ends.
    pub fn flush(&mut self) -> Vec<Vec<u8>> {
        if self.buf.is_empty() {
            return Vec::new();
        }
        vec![std::mem::take(&mut self.buf)]
    }
}

/// Split NAL into RTP payloads <= `max` (keeping the start code in the first fragment).
pub fn packetize_nal(nal: &[u8], max: usize) -> Vec<Vec<u8>> {
    if nal.len() <= max || max < 8 {
        return vec![nal.to_vec()];
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < nal.len() {
        let end = (pos + max).min(nal.len());
        out.push(nal[pos..end].to_vec());
        pos = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annexb_split() {
        let mut p = AnnexBParser::new();
        let data = [0, 0, 0, 1, 0x67, 0x11, 0, 0, 1, 0x68, 0x22];
        let first = p.push(&data);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0], vec![0, 0, 0, 1, 0x67, 0x11]);
        let rest = p.flush();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0], vec![0, 0, 1, 0x68, 0x22]);
    }

    #[test]
    fn packetize() {
        let nal = vec![0u8; 3000];
        let parts = packetize_nal(&nal, 1200);
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), 1200);
        assert_eq!(parts[2].len(), 600);
    }
}
