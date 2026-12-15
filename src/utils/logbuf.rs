//! In-memory ring buffer of recent log lines, fed by a `tracing` layer.
//!
//! `/log` (sudo) reads from here, so the bot can show its own recent logs
//! without depending on the hosting panel / a log file on disk. Only the
//! last [`CAPACITY`] lines are kept; the buffer is process-local and
//! starts empty on every restart.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::Context;
use tracing_subscriber::Layer;

pub const CAPACITY: usize = 500;

fn buffer() -> &'static Mutex<VecDeque<String>> {
    static BUF: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();
    BUF.get_or_init(|| Mutex::new(VecDeque::with_capacity(CAPACITY)))
}

/// Push one line into a ring buffer, evicting the oldest when full.
fn push_to(buf: &mut VecDeque<String>, line: String, capacity: usize) {
    if capacity == 0 {
        return;
    }
    while buf.len() >= capacity {
        buf.pop_front();
    }
    buf.push_back(line);
}

/// Take the last `n` lines (oldest first) from a ring buffer.
fn recent_from(buf: &VecDeque<String>, n: usize) -> Vec<String> {
    let skip = buf.len().saturating_sub(n);
    buf.iter().skip(skip).cloned().collect()
}

pub fn push(line: String) {
    if let Ok(mut buf) = buffer().lock() {
        push_to(&mut buf, line, CAPACITY);
    }
}

/// Last `n` log lines, oldest first. `n` is clamped to [`CAPACITY`].
pub fn recent(n: usize) -> Vec<String> {
    match buffer().lock() {
        Ok(buf) => recent_from(&buf, n.min(CAPACITY)),
        Err(_) => Vec::new(),
    }
}

pub fn len() -> usize {
    buffer().lock().map(|b| b.len()).unwrap_or(0)
}

/// Collects the `message` field plus any structured fields of an event.
#[derive(Default)]
struct MessageVisitor {
    message: String,
    fields: Vec<String>,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }
}

/// `tracing` layer that mirrors every event into the ring buffer.
/// Registered in `init_logging` alongside the stdout fmt layer, behind the
/// same `EnvFilter`, so the buffer holds exactly what the console shows.
pub struct LogBufLayer;

impl<S: Subscriber> Layer<S> for LogBufLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        let mut line = format!(
            "{} {:<5} {}: {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            meta.level(),
            meta.target(),
            visitor.message
        );
        if !visitor.fields.is_empty() {
            line.push_str(" | ");
            line.push_str(&visitor.fields.join(" "));
        }
        push(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_evicts_oldest_when_full() {
        let mut buf = VecDeque::new();
        for i in 0..7 {
            push_to(&mut buf, format!("line{i}"), 5);
        }
        assert_eq!(buf.len(), 5);
        assert_eq!(
            recent_from(&buf, 5),
            vec!["line2", "line3", "line4", "line5", "line6"]
        );
    }

    #[test]
    fn recent_returns_last_n_oldest_first() {
        let mut buf = VecDeque::new();
        for i in 0..10 {
            push_to(&mut buf, format!("l{i}"), CAPACITY);
        }
        assert_eq!(recent_from(&buf, 3), vec!["l7", "l8", "l9"]);
        // Asking for more than buffered returns everything.
        assert_eq!(recent_from(&buf, 999).len(), 10);
        assert!(recent_from(&buf, 0).is_empty());
    }

    #[test]
    fn zero_capacity_keeps_nothing() {
        let mut buf = VecDeque::new();
        push_to(&mut buf, "x".to_string(), 0);
        assert!(buf.is_empty());
    }
}
