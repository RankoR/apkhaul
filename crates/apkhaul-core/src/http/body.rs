use std::io::{self, ErrorKind, Write};

use flate2::write::MultiGzDecoder;

/// Collects the body of a response up to a limit and unpacks it on the way.
pub(super) enum Body {
    Plain(Limited),
    Gzip(Box<MultiGzDecoder<Limited>>),
}

impl Body {
    pub(super) fn new(is_gzip: bool, max_len: usize) -> Self {
        let data = Limited {
            data: Vec::new(),
            max_len,
        };
        if is_gzip {
            Self::Gzip(Box::new(MultiGzDecoder::new(data)))
        } else {
            Self::Plain(data)
        }
    }

    /// Fails with [`ErrorKind::FileTooLarge`] if the unpacked body is longer than the limit.
    pub(super) fn push(&mut self, chunk: &[u8]) -> io::Result<()> {
        match self {
            Self::Plain(body) => body.write_all(chunk),
            Self::Gzip(body) => body.write_all(chunk),
        }
    }

    pub(super) fn finish(self) -> io::Result<Vec<u8>> {
        match self {
            Self::Plain(body) => Ok(body.data),
            Self::Gzip(body) => body.finish().map(|body| body.data),
        }
    }
}

pub(super) struct Limited {
    data: Vec<u8>,
    max_len: usize,
}

impl Write for Limited {
    fn write(&mut self, chunk: &[u8]) -> io::Result<usize> {
        if chunk.len() > self.max_len - self.data.len() {
            return Err(ErrorKind::FileTooLarge.into());
        }
        self.data.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
