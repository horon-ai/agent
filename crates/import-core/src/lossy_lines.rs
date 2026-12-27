use std::fs::File;
use std::io::{self, BufRead, BufReader};

/// Line iterator over a file that lossy-decodes non-UTF-8 lines instead of
/// failing or truncating the rest of the file. Real OS I/O errors still yield
/// `Err`.
pub struct LossyLines {
    reader: BufReader<File>,
    buf: Vec<u8>,
}

impl LossyLines {
    pub fn new(file: File) -> Self {
        Self {
            reader: BufReader::new(file),
            buf: Vec::new(),
        }
    }
}

impl Iterator for LossyLines {
    type Item = io::Result<String>;

    fn next(&mut self) -> Option<Self::Item> {
        self.buf.clear();
        match self.reader.read_until(b'\n', &mut self.buf) {
            Ok(0) => None,
            Ok(_) => {
                if self.buf.last() == Some(&b'\n') {
                    self.buf.pop();
                    if self.buf.last() == Some(&b'\r') {
                        self.buf.pop();
                    }
                }
                let line = match std::str::from_utf8(&self.buf) {
                    Ok(valid) => valid.to_owned(),
                    Err(_) => String::from_utf8_lossy(&self.buf).into_owned(),
                };
                Some(Ok(line))
            }
            Err(error) => Some(Err(error)),
        }
    }
}
