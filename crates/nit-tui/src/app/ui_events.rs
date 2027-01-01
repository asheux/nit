//! Wait for keyboard input and provider output together. Crossterm requires
//! one owner for both poll and read. Only that reader waits on the TTY.
//! A slow frame applies backpressure to input without dropping keystrokes.
use std::io;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{bounded, never, select_biased, Receiver, Sender, TryRecvError};
use crossterm::event::{self, Event};
use nit_core::AgentBusEvent;

pub(crate) struct UiEvents {
    pub input: Receiver<io::Result<Event>>,
    pub codex: Inbox,
    pub claude: Inbox,
    check_input: Sender<Sender<()>>,
    pending_check: Option<Receiver<()>>,
    stop: Sender<()>,
    reader: Option<JoinHandle<()>>,
    #[cfg(unix)]
    tty_check: Option<std::time::Instant>,
}

pub(crate) struct Inbox {
    events: Receiver<AgentBusEvent>,
    first: Option<AgentBusEvent>,
}

// Per provider and per UI pass, including the event that woke the UI.
// A backlog stays on its FIFO and wakes the next pass immediately.
const PROVIDER_BATCH: usize = 64;

impl Inbox {
    fn new(events: &Receiver<AgentBusEvent>) -> Self {
        Self {
            events: events.clone(),
            first: None,
        }
    }

    fn received(&mut self, event: Result<AgentBusEvent, crossbeam_channel::RecvError>) {
        match event {
            Ok(event) => self.first = Some(event),
            // Disabled or stopped runners must not keep the UI awake.
            Err(_) => self.events = never(),
        }
    }

    pub fn drain(&mut self) -> impl Iterator<Item = AgentBusEvent> + '_ {
        // Finish the current batch even if a producer keeps sending. Later
        // arrivals wake the next iteration after input and the other bus.
        self.first
            .take()
            .into_iter()
            .chain(self.events.try_iter().take(self.events.len()))
            .take(PROVIDER_BATCH)
    }
}

impl UiEvents {
    pub fn start(
        codex: &Receiver<AgentBusEvent>,
        claude: &Receiver<AgentBusEvent>,
    ) -> io::Result<Self> {
        let (tx, input) = bounded(128);
        let (check_input, checks) = bounded::<Sender<()>>(1);
        let (stop, quit) = bounded(1);
        let reader = thread::Builder::new()
            .name("nit-input".into())
            .spawn(move || {
                while quit.is_empty() {
                    // Answer only between complete read/send pairs. The
                    // terminal may have more events than fit in our queue.
                    let check = checks.try_recv().ok();
                    let timeout = if check.is_some() {
                        Duration::ZERO
                    } else {
                        Duration::from_millis(50)
                    };
                    let event = match event::poll(timeout) {
                        Ok(false) => {
                            if let Some(reply) = check.filter(|_| tx.is_empty()) {
                                let _ = reply.send(());
                            }
                            continue;
                        }
                        Ok(true) if quit.is_empty() => event::read(),
                        Ok(true) => break,
                        Err(err) => Err(err),
                    };
                    let failed = event.is_err();
                    select_biased! {
                        recv(quit) -> _ => break,
                        send(tx, event) -> sent => if failed || sent.is_err() { break; },
                    }
                }
            })?;
        Ok(Self {
            input,
            check_input,
            pending_check: None,
            codex: Inbox::new(codex),
            claude: Inbox::new(claude),
            stop,
            reader: Some(reader),
            #[cfg(unix)]
            tty_check: io::IsTerminal::is_terminal(&io::stdout()).then(std::time::Instant::now),
        })
    }

    /// An abandoned pseudoterminal can lose its master without delivering
    /// SIGHUP. Check the output descriptor independently of the sole input
    /// reader. Resizing to zero, a full output buffer and SIGSTOP are safe.
    #[cfg(unix)]
    pub(crate) fn terminal_gone(&mut self) -> bool {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};

        let Some(last) = &mut self.tty_check else {
            return false;
        };
        if last.elapsed() < Duration::from_millis(250) {
            return false;
        }
        *last = std::time::Instant::now();
        let out = io::stdout();
        let mut fds = [PollFd::new(&out, PollFlags::OUT)];
        poll(&mut fds, Some(&Timespec::default())).is_ok()
            && fds[0].revents().contains(PollFlags::HUP)
    }

    #[cfg(not(unix))]
    pub(crate) fn terminal_gone(&mut self) -> bool {
        false
    }

    /// The event that woke the UI and the rest of its burst share a single
    /// allowance. Any such event invalidates a prior restore acknowledgement.
    pub fn input_burst(
        &mut self,
        first: Option<Event>,
    ) -> impl Iterator<Item = io::Result<Event>> + '_ {
        self.pending_check = None;
        first
            .into_iter()
            .map(Ok)
            .chain(self.input.try_iter())
            .take(32)
    }

    /// Confirm that the reader drained the TTY before restoring a hidden
    /// shell. Keep painting the warning while the reader is polling. Never
    /// block the renderer or consume keys from the regular input path.
    pub fn input_drained(&mut self) -> bool {
        if !self.input.is_empty() {
            self.pending_check = None;
            return false;
        }
        if let Some(ack) = self.pending_check.as_ref() {
            match ack.try_recv() {
                Ok(()) => {
                    self.pending_check = None;
                    return self.input.is_empty();
                }
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => self.pending_check = None,
            }
        }
        let (reply, ack) = bounded(1);
        if self.check_input.try_send(reply).is_ok() {
            self.pending_check = Some(ack);
        }
        false
    }

    /// Wake as soon as any search stage finishes. Only observe readiness
    /// here so the normal drain still applies index, results and preview in
    /// order, even when a key changes the query at the same instant.
    pub(super) fn wait_for_search(
        &mut self,
        timeout: Duration,
        search: &super::FuzzySearchRuntime,
    ) -> io::Result<Option<Event>> {
        if !timeout.is_zero() && self.codex.first.is_none() && self.claude.first.is_none() {
            let mut ready = crossbeam_channel::Select::new();
            ready.recv(&self.input);
            ready.recv(&self.codex.events);
            ready.recv(&self.claude.events);
            ready.recv(&search.indexer.events);
            ready.recv(&search.fuzzy.events);
            ready.recv(&search.content.events);
            ready.recv(&search.preview.events);
            let _ = ready.ready_timeout(timeout);
        }
        self.wait(Duration::ZERO)
    }

    /// A provider wake leaves its first event in order for the normal drain.
    /// A key always wins a tie, including a pending cancellation or quit.
    pub fn wait(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
        if self.codex.first.is_some() || self.claude.first.is_some() {
            return self.input.try_recv().ok().transpose();
        }
        select_biased! {
            recv(self.input) -> key => return key.map_err(|_| io::Error::other("terminal input stopped"))?.map(Some),
            recv(self.codex.events) -> event => self.codex.received(event),
            recv(self.claude.events) -> event => self.claude.received(event),
            default(timeout) => {}
        }
        Ok(None)
    }
}

impl Drop for UiEvents {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        if let Some(reader) = self.reader.take() {
            // The reader owns the only input sender. Normally it disconnects
            // within one 50 ms poll. Crossterm 0.27 can instead loop inside
            // poll on EOF/EIO after a PTY hangup, even with a timeout. Let
            // the process finish cleanup in that case. Drain queued events
            // under one deadline so a full input queue cannot stall exit.
            let deadline = std::time::Instant::now() + Duration::from_millis(150);
            loop {
                match self.input.recv_deadline(deadline) {
                    Ok(_) => continue,
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                        let _ = reader.join();
                        break;
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        tracing::warn!("Terminal input did not stop during shutdown");
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_waits_for_the_reader_without_eating_input_or_blocking_a_full_queue() {
        let (keys, input) = bounded(1);
        let (check_input, checks) = bounded(1);
        let mut ui = UiEvents {
            input,
            check_input,
            pending_check: None,
            codex: Inbox::new(&never()),
            claude: Inbox::new(&never()),
            stop: bounded(1).0,
            reader: None,
            #[cfg(unix)]
            tty_check: None,
        };
        let timeout = Duration::from_secs(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                // The UI sampled an empty channel while the reader was
                // finishing a resize. The next send needs the UI to drain.
                let first = checks.recv_timeout(timeout).unwrap();
                keys.send(Ok(Event::Resize(80, 20))).unwrap();
                keys.send(Ok(Event::Paste("hidden".into()))).unwrap();
                drop(first);
            });
            assert!(!ui.input_drained());
            assert_eq!(ui.wait(timeout).unwrap(), Some(Event::Resize(80, 20)));
            assert_eq!(
                ui.wait(timeout).unwrap(),
                Some(Event::Paste("hidden".into()))
            );
        });
        // A frame can render while the reader is waiting on an idle TTY.
        assert!(!ui.input_drained());
        let pending = checks.try_recv().unwrap();
        assert!(!ui.input_drained());
        assert!(checks.is_empty());
        pending.send(()).unwrap();
        // A resize after the acknowledgement makes it stale even if the
        // event queue has been drained again by the next frame.
        keys.send(Ok(Event::Resize(120, 40))).unwrap();
        let first = ui.wait(timeout).unwrap();
        assert_eq!(ui.input_burst(first).count(), 1);
        assert!(!ui.input_drained());
        checks.try_recv().unwrap().send(()).unwrap();
        assert!(ui.input_drained());
        keys.send(Ok(Event::Paste("visible".into()))).unwrap();
        assert_eq!(
            ui.wait(timeout).unwrap(),
            Some(Event::Paste("visible".into()))
        );
    }

    #[test]
    fn input_has_priority_and_provider_wakes_preserve_fifo() {
        let (keys, input) = bounded(1);
        let (a, codex) = bounded(2);
        let (b, claude) = bounded(2);
        let mut ui = UiEvents {
            input,
            check_input: bounded(1).0,
            pending_check: None,
            codex: Inbox::new(&codex),
            claude: Inbox::new(&claude),
            stop: bounded(1).0,
            reader: None,
            #[cfg(unix)]
            tty_check: None,
        };
        let event = |id: &str| AgentBusEvent::TurnHeartbeat {
            agent_id: id.into(),
            mission_id: None,
        };
        let timeout = Duration::from_secs(2);
        a.send(event("a1")).unwrap();
        keys.send(Ok(Event::Resize(80, 30))).unwrap();
        assert_eq!(ui.wait(timeout).unwrap(), Some(Event::Resize(80, 30)));
        assert_eq!(ui.wait(timeout).unwrap(), None);
        assert!(ui.codex.first.is_some());
        a.send(event("a2")).unwrap();
        let mut batch = ui.codex.drain();
        a.send(event("a3")).unwrap();
        for id in ["a1", "a2"] {
            assert!(
                matches!(batch.next(), Some(AgentBusEvent::TurnHeartbeat{agent_id,..}) if agent_id == id)
            );
        }
        assert!(batch.next().is_none());
        drop(batch);
        assert_eq!(ui.codex.drain().count(), 1);
        drop(a);
        ui.wait(timeout).unwrap();
        b.send(event("b1")).unwrap();
        ui.wait(timeout).unwrap();
        assert_eq!(ui.claude.drain().count(), 1);
    }

    #[test]
    fn a_provider_backlog_yields_to_the_other_provider_and_input_between_batches() {
        let (keys, input) = bounded(1);
        let (a, codex) = crossbeam_channel::unbounded();
        let (b, claude) = bounded(1);
        let mut ui = UiEvents {
            input,
            check_input: bounded(1).0,
            pending_check: None,
            codex: Inbox::new(&codex),
            claude: Inbox::new(&claude),
            stop: bounded(1).0,
            reader: None,
            #[cfg(unix)]
            tty_check: None,
        };
        let count = PROVIDER_BATCH * 100 + 1;
        for id in 0..count {
            a.send(AgentBusEvent::TurnHeartbeat {
                agent_id: id.to_string(),
                mission_id: None,
            })
            .unwrap();
        }
        b.send(AgentBusEvent::TurnHeartbeat {
            agent_id: "other".into(),
            mission_id: None,
        })
        .unwrap();
        let mut seen = 0;
        while seen < count {
            assert_eq!(ui.wait(Duration::ZERO).unwrap(), None);
            let before = seen;
            for event in ui.codex.drain() {
                assert!(
                    matches!(event, AgentBusEvent::TurnHeartbeat { agent_id, .. }
                    if agent_id == seen.to_string())
                );
                seen += 1;
            }
            assert_eq!(seen - before, (count - before).min(PROVIDER_BATCH));
            if before == 0 {
                assert_eq!(ui.claude.drain().count(), 1);
                assert!(!codex.is_empty());
                keys.send(Ok(Event::Resize(100, 40))).unwrap();
                assert_eq!(
                    ui.wait(Duration::ZERO).unwrap(),
                    Some(Event::Resize(100, 40))
                );
            }
        }
        assert!(codex.is_empty());
    }
}
