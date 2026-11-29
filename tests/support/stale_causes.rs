//! Why queries ran again: the memo that was out of date and the query that changed under it, and the source roots that were
//! not what they were.

/// What made queries run again, counted by cause, from Salsa's own events and the loader's.
#[derive(Default, Clone)]
pub struct StaleCauses(std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, usize>>>);

struct Fields {
    memo: String,
    changed: String,
    root: String,
}

impl tracing::field::Visit for Fields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}").trim_matches('"').to_owned();
        match field.name() {
            "memo" => self.memo = text,
            "changed" => self.changed = text,
            "root" | "library" | "added" | "removed" | "renumbered" => {
                self.root.push_str(&format!(" {}={value:?}", field.name()));
            }
            _ => {}
        }
    }
}

impl<S> tracing_subscriber::Layer<S> for StaleCauses
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let cause = match event.metadata().target() {
            "salsa::stale" => {
                let mut fields = Fields { memo: String::new(), changed: String::new(), root: String::new() };
                event.record(&mut fields);
                format!("{} <- {}", fields.memo, fields.changed)
            }
            "cordial::source_root" => {
                let mut fields = Fields { memo: String::new(), changed: String::new(), root: String::new() };
                event.record(&mut fields);
                // Only the event that says what a root gained and lost.
                if !fields.root.contains("added=") {
                    return;
                }
                format!("a source root changed:{}", fields.root.chars().take(260).collect::<String>())
            }
            _ => return,
        };
        if let Ok(mut causes) = self.0.lock() {
            *causes.entry(cause).or_default() += 1;
        }
    }
}

impl StaleCauses {
    /// The causes since the last call, most often first.
    pub fn take(&self) -> Vec<(String, usize)> {
        let mut causes: Vec<_> = self
            .0
            .lock()
            .map(|mut causes| std::mem::take(&mut *causes))
            .unwrap_or_default()
            .into_iter()
            .collect();
        causes.sort_by_key(|(name, count)| (std::cmp::Reverse(*count), name.clone()));
        causes
    }
}
