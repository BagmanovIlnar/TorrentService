// Кольцевой буфер логов для вкладки «Журнал»: tracing пишет сюда и в stdout (docker logs).

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};

const CAP: usize = 1000;

#[derive(Clone, Default)]
pub struct LogBuf(pub Arc<Mutex<VecDeque<(u64, String)>>>);

impl LogBuf {
    /// Записи с id > after_id
    pub fn entries(&self, after_id: u64) -> Vec<(u64, String)> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| *id > after_id)
            .cloned()
            .collect()
    }
}

/// Уровень по подстроке в начале строки (формат tracing_subscriber::fmt, ANSI выключен).
pub fn level_of(line: &str) -> &'static str {
    let head: String = line.chars().take(80).collect();
    if head.contains("ERROR") {
        "ERROR"
    } else if head.contains("WARN") {
        "WARN"
    } else if head.contains("DEBUG") {
        "DEBUG"
    } else if head.contains("TRACE") {
        "TRACE"
    } else {
        "INFO"
    }
}

pub struct LogWriter {
    buf: Arc<Mutex<VecDeque<(u64, String)>>>,
    line: String,
    out: io::Stdout,
}

impl Write for LogWriter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.out.write_all(b)?;
        self.line.push_str(&String::from_utf8_lossy(b));
        while let Some(i) = self.line.find('\n') {
            let l: String = self.line.drain(..=i).collect();
            let l = l.trim_end().to_string();
            let mut q = self.buf.lock().unwrap();
            let id = q.back().map(|(i, _)| i + 1).unwrap_or(1);
            q.push_back((id, l));
            while q.len() > CAP {
                q.pop_front();
            }
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// MakeWriter для tracing_subscriber::fmt().with_writer(...)
pub fn make_writer(buf: &LogBuf) -> impl Fn() -> LogWriter {
    let buf = buf.0.clone();
    move || LogWriter { buf: buf.clone(), line: String::new(), out: io::stdout() }
}

/// Установить подписчик: env-фильтр (RUST_LOG), без ANSI, вывод в stdout + буфер.
pub fn init(buf: &LogBuf) {
    use tracing_subscriber::EnvFilter;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_ansi(false)
        .with_writer(make_writer(buf))
        .init();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_keeps_last_lines_and_ids_grow() {
        let buf = LogBuf::default();
        {
            let mut w = make_writer(&buf)();
            w.write_all(b"2024 INFO a: one\n2024 WARN b: tw").unwrap();
            w.write_all(b"o\n2024 ERROR c: three\n").unwrap();
        }
        let all = buf.entries(0);
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].1, "2024 WARN b: two");
        assert_eq!(buf.entries(2).len(), 1);
        assert_eq!(level_of(&all[1].1), "WARN");
        assert_eq!(level_of(&all[2].1), "ERROR");
        assert_eq!(level_of(&all[0].1), "INFO");
    }
}
