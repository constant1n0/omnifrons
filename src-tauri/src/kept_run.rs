//! The latest adapter run's wire frames, kept in memory so a restarted
//! window can attach to the run (RM-4, VP-S15: "degraded-with-replay
//! rather than a silent gap").
//!
//! [`KeptRuns::begin`] replaces the kept run at an accepted launch and
//! hands the run's forwarder a [`KeptRunWriter`]. The writer keeps every
//! frame it is given, as it leaves the sequencer, up to [`MAX_KEPT_FRAMES`]
//! frames and [`MAX_KEPT_BYTES`] of serialized JSON, evicting the oldest,
//! and sends it to the run's one attached sink. [`KeptRuns::attach`]
//! returns every kept frame and installs its sink for the live ones.
//!
//! Each run has one lock, taken for push, eviction, live send and attach,
//! so an attachment can neither miss nor repeat a frame. It is held while
//! one frame is handed to the sink, or while the kept frames are copied for
//! an attachment. It is never held across a disk write or another lock of
//! the shell; a Tauri channel takes its own short internal locks while
//! sending. A sink must not call back into [`KeptRuns`].
//!
//! An attachment's kept frames are its answer, never sent through the sink:
//! Tauri holds a channel's larger messages until the page fetches them, so
//! a page that died would leave a copy of the whole run behind each time.
//!
//! The slot naming the current run is a separate lock, never held while a
//! run's lock is taken. A replaced run stops keeping, and its memory is
//! released, but its forwarder still sends to the sink it holds, so the
//! window that started it sees the rest of it as before. No frame of an
//! older run reaches a newer one: each writer only reaches its own run.
//!
//! Nothing here logs a prompt or a frame.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
use omnifrons_domain::outbox::RunId;

use crate::ipc::dto::{HarnessFrame, ProcessIdDto};

/// At most this many frames are kept.
pub(crate) const MAX_KEPT_FRAMES: usize = 2_000;

/// At most this many bytes of serialized frames are kept, unless a single
/// frame is larger, which is then kept alone.
pub(crate) const MAX_KEPT_BYTES: usize = 8 * 1024 * 1024;

/// Where a run's frames go: `false` means the window behind it is gone, and
/// the sink is dropped.
pub(crate) type FrameSink = Box<dyn FnMut(HarnessFrame) -> bool + Send>;

/// What the shell knows of a run at its launch.
pub(crate) struct KeptRunInfo {
    pub process: ProcessIdDto,
    pub run_id: RunId,
    pub adapter: AdapterId,
    pub prompt: AgentPrompt,
}

/// Frames evicted from the kept run, and the supervisor drops those
/// frames announced (their `droppedBefore`), which no kept frame repeats.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Evicted {
    pub frames: u64,
    pub drops: u64,
}

/// The kept run as [`KeptRuns::summary`] reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptRunSummary {
    pub process: ProcessIdDto,
    pub run_id: String,
    pub adapter: String,
    pub prompt: String,
    pub ended: bool,
    pub kept: usize,
    pub kept_bytes: usize,
    pub evicted: Evicted,
}

/// What an accepted attachment gets: every kept frame, in order. The live
/// ones after them go to its sink.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Attached {
    pub frames: Vec<HarnessFrame>,
    pub evicted: Evicted,
}

/// Why an attachment was refused: the run id is not the kept run's,
/// because it was never kept or a newer launch replaced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotKept;

struct Run {
    info: KeptRunInfo,
    frames: VecDeque<(HarnessFrame, usize)>,
    bytes: usize,
    evicted: Evicted,
    ended: bool,
    replaced: bool,
    sink: Option<FrameSink>,
}

/// The slot holding the latest adapter run, managed once by the shell.
#[derive(Default)]
pub(crate) struct KeptRuns {
    slot: Mutex<Option<Arc<Mutex<Run>>>>,
}

/// The forwarder's handle on its own run.
pub(crate) struct KeptRunWriter {
    run: Arc<Mutex<Run>>,
}

impl KeptRuns {
    /// Keep a new run, replacing the previous one, with `sink` attached.
    pub(crate) fn begin(&self, info: KeptRunInfo, sink: FrameSink) -> KeptRunWriter {
        let run = Run::new(info, sink, false);
        let previous = self.slot().replace(Arc::clone(&run));
        if let Some(previous) = previous {
            let mut previous = lock_run(&previous);
            previous.replaced = true;
            previous.frames = VecDeque::new();
            previous.bytes = 0;
        }
        KeptRunWriter { run }
    }

    /// The kept run, or `None` before the first accepted launch.
    pub(crate) fn summary(&self) -> Option<KeptRunSummary> {
        loop {
            let current = self.current()?;
            let run = lock_run(&current);
            // A launch replaced the run since the slot was read.
            if run.replaced {
                continue;
            }
            return Some(KeptRunSummary {
                process: run.info.process,
                run_id: run.info.run_id.as_str().to_string(),
                adapter: run.info.adapter.as_str().to_string(),
                prompt: run.info.prompt.as_str().to_string(),
                ended: run.ended,
                kept: run.frames.len(),
                kept_bytes: run.bytes,
                evicted: run.evicted,
            });
        }
    }

    /// Every kept frame of `run_id`, in order, with `sink` attached for the
    /// live ones after them in place of the previous sink.
    ///
    /// # Errors
    ///
    /// [`NotKept`] when `run_id` is not the kept run's.
    pub(crate) fn attach(&self, run_id: &str, sink: FrameSink) -> Result<Attached, NotKept> {
        let run = self.current().ok_or(NotKept)?;
        let (attached, unused) = {
            let mut run = lock_run(&run);
            // A launch may have replaced the run since the slot was read.
            if run.replaced || run.info.run_id.as_str() != run_id {
                return Err(NotKept);
            }
            let attached = Attached {
                frames: run.frames.iter().map(|(frame, _)| frame.clone()).collect(),
                evicted: run.evicted,
            };
            // Nothing live follows an ended run.
            let unused = if run.ended {
                Some(sink)
            } else {
                run.sink.replace(sink)
            };
            (attached, unused)
        };
        // Dropped outside the lock: a Tauri channel's drop sends its end
        // message.
        drop(unused);
        Ok(attached)
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Option<Arc<Mutex<Run>>>> {
        crate::lock_recovery::lock(&self.slot, "kept_run_slot")
    }

    fn current(&self) -> Option<Arc<Mutex<Run>>> {
        self.slot().clone()
    }
}

fn lock_run(run: &Mutex<Run>) -> std::sync::MutexGuard<'_, Run> {
    crate::lock_recovery::lock(run, "kept_run")
}

impl KeptRunWriter {
    /// A run that is only sent to `sink`, never kept: a launch its caller
    /// already gave up on, whose process is about to be stopped.
    pub(crate) fn unkept(info: KeptRunInfo, sink: FrameSink) -> Self {
        Self {
            run: Run::new(info, sink, true),
        }
    }

    /// Keep `frame` and send it to the attached sink. A sink that fails is
    /// dropped; the run goes on being kept.
    pub(crate) fn push(&self, frame: HarnessFrame) {
        let size = serde_json::to_vec(&frame).map_or(0, |json| json.len());
        let sink_lost = {
            let mut run = lock_run(&self.run);
            let failed = run.sink.as_mut().is_some_and(|sink| !sink(frame.clone()));
            let lost = if failed { run.sink.take() } else { None };
            if !run.replaced {
                run.keep(frame, size);
            }
            lost
        };
        // Dropped here, outside the lock: a Tauri channel's drop sends its
        // end message.
        if let Some(lost) = sink_lost {
            drop(lost);
            tracing::warn!(
                "an adapter run lost its window's channel; it is still drained, logged and kept"
            );
        }
    }
}

impl Drop for KeptRunWriter {
    fn drop(&mut self) {
        let released = {
            let mut run = lock_run(&self.run);
            run.ended = true;
            run.sink.take()
        };
        drop(released);
    }
}

impl Run {
    fn new(info: KeptRunInfo, sink: FrameSink, replaced: bool) -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            info,
            frames: VecDeque::new(),
            bytes: 0,
            evicted: Evicted::default(),
            ended: false,
            replaced,
            sink: Some(sink),
        }))
    }

    fn keep(&mut self, frame: HarnessFrame, size: usize) {
        if matches!(frame, HarnessFrame::State { .. }) {
            self.ended = true;
        }
        self.frames.push_back((frame, size));
        self.bytes += size;
        while self.frames.len() > 1
            && (self.frames.len() > MAX_KEPT_FRAMES || self.bytes > MAX_KEPT_BYTES)
        {
            let Some((evicted, size)) = self.frames.pop_front() else {
                break;
            };
            self.bytes -= size;
            self.evicted.frames += 1;
            self.evicted.drops += dropped_before(&evicted);
        }
    }
}

const fn dropped_before(frame: &HarnessFrame) -> u64 {
    match frame {
        HarnessFrame::Stdout { dropped_before, .. }
        | HarnessFrame::Stderr { dropped_before, .. }
        | HarnessFrame::State { dropped_before, .. }
        | HarnessFrame::Event { dropped_before, .. } => *dropped_before,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use omnifrons_domain::adapter::{AdapterId, AgentPrompt};
    use omnifrons_domain::outbox::RunId;

    use super::{
        Evicted, FrameSink, KeptRunInfo, KeptRunWriter, KeptRuns, MAX_KEPT_BYTES, MAX_KEPT_FRAMES,
        NotKept,
    };
    use crate::ipc::dto::{AdapterEventDto, HarnessFrame, ProcessIdDto, ProcessTerminalStateDto};

    fn info(run: &str, prompt: &str) -> KeptRunInfo {
        KeptRunInfo {
            process: ProcessIdDto(7),
            run_id: RunId::new(run).expect("valid run id"),
            adapter: AdapterId::claude_code(),
            prompt: AgentPrompt::new(prompt.to_string()).expect("valid prompt"),
        }
    }

    fn event(seq: u64, dropped_before: u64, text: &str) -> HarnessFrame {
        HarnessFrame::event_dto(
            ProcessIdDto(7),
            seq,
            dropped_before,
            AdapterEventDto::Diagnostic {
                text: text.to_string(),
            },
        )
    }

    fn state(seq: u64) -> HarnessFrame {
        HarnessFrame::State {
            id: ProcessIdDto(7),
            seq,
            dropped_before: 0,
            terminal: ProcessTerminalStateDto::from(omnifrons_app::ProcessTerminalState::Exited {
                code: Some(0),
            }),
        }
    }

    fn seq_of(frame: &HarnessFrame) -> u64 {
        match frame {
            HarnessFrame::Stdout { seq, .. }
            | HarnessFrame::Stderr { seq, .. }
            | HarnessFrame::State { seq, .. }
            | HarnessFrame::Event { seq, .. } => *seq,
        }
    }

    /// A sink that records the `seq` of every frame it is sent.
    fn recorder() -> (Arc<Mutex<Vec<u64>>>, FrameSink) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&seen);
        let sink: FrameSink = Box::new(move |frame| {
            into.lock().expect("recorder").push(seq_of(&frame));
            true
        });
        (seen, sink)
    }

    fn quiet() -> FrameSink {
        Box::new(|_| true)
    }

    fn seen(recorded: &Arc<Mutex<Vec<u64>>>) -> Vec<u64> {
        recorded.lock().expect("recorder").clone()
    }

    /// Attaches `sink` to `run` and returns the `seq` of every kept frame.
    fn attach(runs: &KeptRuns, run: &str, sink: FrameSink) -> Vec<u64> {
        let attached = runs.attach(run, sink).expect("the kept run");
        attached.frames.iter().map(seq_of).collect()
    }

    fn bytes_of(frame: &HarnessFrame) -> usize {
        serde_json::to_vec(frame).expect("serializable").len()
    }

    /// S13: the run appears at `begin`, with its launch facts, before any
    /// frame; each pushed frame is kept and sent live to the launch sink.
    #[test]
    fn a_begun_run_is_kept_with_its_launch_facts_and_its_frames_go_live() {
        let runs = KeptRuns::default();
        assert_eq!(runs.summary(), None, "nothing before the first launch");
        let (live, sink) = recorder();
        let writer = runs.begin(info("run-1-0-1", "fix the bug"), sink);
        let summary = runs.summary().expect("kept at begin");
        assert_eq!(
            (
                summary.run_id.as_str(),
                summary.prompt.as_str(),
                summary.kept
            ),
            ("run-1-0-1", "fix the bug", 0)
        );
        assert_eq!(
            (summary.process, summary.adapter.as_str()),
            (ProcessIdDto(7), "claude-code")
        );
        assert!(!summary.ended);

        writer.push(event(0, 0, "a"));
        writer.push(event(1, 0, "b"));

        assert_eq!(seen(&live), vec![0, 1]);
        assert_eq!(runs.summary().expect("kept").kept, 2);
    }

    /// S14: a forwarder and an attachment racing on real threads: the
    /// kept frames it gets and the live ones its sink is sent are, together,
    /// every frame once and in order, whenever it attached.
    #[test]
    fn an_attachment_racing_the_forwarder_sees_every_frame_once_in_order() {
        const FRAMES: u64 = 400;
        for iteration in 0..200_u64 {
            let runs = Arc::new(KeptRuns::default());
            let writer = runs.begin(info("run-1-0-1", "p"), quiet());
            let (live, sink) = recorder();
            let mut kept = Vec::new();
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for seq in 0..FRAMES {
                        writer.push(event(seq, 0, "x"));
                        if seq % 16 == 0 {
                            std::thread::yield_now();
                        }
                    }
                });
                scope.spawn(|| {
                    for _ in 0..(iteration * 37) % 2_000 {
                        std::hint::spin_loop();
                    }
                    kept = attach(&runs, "run-1-0-1", sink);
                });
            });
            kept.extend(seen(&live));
            assert_eq!(
                kept,
                (0..FRAMES).collect::<Vec<_>>(),
                "iteration {iteration}"
            );
        }
    }

    /// S13: at most 2,000 frames; the oldest goes first and is counted.
    #[test]
    fn the_oldest_frames_are_evicted_past_two_thousand() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        for seq in 0..MAX_KEPT_FRAMES as u64 {
            writer.push(event(seq, 0, "x"));
        }
        let full = runs.summary().expect("kept");
        assert_eq!(
            (full.kept, full.evicted),
            (MAX_KEPT_FRAMES, Evicted::default())
        );

        writer.push(event(MAX_KEPT_FRAMES as u64, 0, "x"));

        let attached = runs.attach("run-1-0-1", quiet()).expect("kept");
        assert_eq!(
            attached.evicted,
            Evicted {
                frames: 1,
                drops: 0
            }
        );
        assert_eq!(
            attached.frames.iter().map(seq_of).collect::<Vec<_>>(),
            (1..=MAX_KEPT_FRAMES as u64).collect::<Vec<_>>()
        );
    }

    /// S13: at most 8 MiB of serialized frames, each measured as the
    /// channel would serialize it.
    #[test]
    fn the_oldest_frames_are_evicted_past_eight_mebibytes() {
        let frame = event(0, 0, &"y".repeat(8_000));
        let size = bytes_of(&frame);
        let fit = MAX_KEPT_BYTES / size;
        assert!(fit < MAX_KEPT_FRAMES, "the byte cap binds first");
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        for _ in 0..fit {
            writer.push(frame.clone());
        }
        let full = runs.summary().expect("kept");
        assert_eq!(
            (full.kept, full.kept_bytes, full.evicted.frames),
            (fit, fit * size, 0)
        );

        writer.push(frame.clone());

        let after = runs.summary().expect("kept");
        assert_eq!(
            (after.kept, after.kept_bytes, after.evicted.frames),
            (fit, fit * size, 1)
        );
    }

    /// A single frame above the byte cap evicts everything before it and
    /// is kept alone.
    #[test]
    fn a_frame_above_the_byte_cap_is_kept_alone() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        writer.push(event(0, 0, "small"));
        let huge = event(1, 0, &"z".repeat(MAX_KEPT_BYTES));
        let huge_size = bytes_of(&huge);

        writer.push(huge);

        let summary = runs.summary().expect("kept");
        assert_eq!(
            (summary.kept, summary.kept_bytes, summary.evicted.frames),
            (1, huge_size, 1)
        );
    }

    /// S13: the terminal state frame is the last and stays kept; the run
    /// reads as ended.
    #[test]
    fn the_terminal_frame_is_kept_and_the_run_reads_as_ended() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        for seq in 0..2_500 {
            writer.push(event(seq, 0, "x"));
        }
        writer.push(state(2_500));

        let summary = runs.summary().expect("kept");
        assert!(summary.ended);
        assert_eq!(
            (summary.kept, summary.evicted.frames),
            (MAX_KEPT_FRAMES, 501)
        );
        assert_eq!(attach(&runs, "run-1-0-1", quiet()).last(), Some(&2_500));
    }

    /// A run whose forwarder ended without a terminal frame reads as ended
    /// once its writer is gone.
    #[test]
    fn a_run_reads_as_ended_once_its_writer_is_dropped() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        writer.push(event(0, 0, "cut off"));
        drop(writer);
        assert!(runs.summary().expect("kept").ended);
    }

    /// The drops an evicted frame announced are reported apart from the
    /// evicted frames themselves; a kept frame's drops are not counted.
    #[test]
    fn an_evicted_frames_announced_drops_are_reported_apart() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "p"), quiet());
        writer.push(event(0, 5, "after five drops"));
        writer.push(event(1, 2, "after two more"));
        for seq in 2..MAX_KEPT_FRAMES as u64 {
            writer.push(event(seq, 0, "x"));
        }
        writer.push(event(MAX_KEPT_FRAMES as u64, 9, "kept, after nine"));

        let evicted = runs.summary().expect("kept").evicted;
        assert_eq!(
            evicted,
            Evicted {
                frames: 1,
                drops: 5
            }
        );
    }

    /// S14: the latest attachment wins; the earlier sink gets nothing more.
    #[test]
    fn a_second_attachment_replaces_the_first() {
        let runs = KeptRuns::default();
        let (launch, launch_sink) = recorder();
        let writer = runs.begin(info("run-1-0-1", "p"), launch_sink);
        writer.push(event(0, 0, "x"));
        let (first, first_sink) = recorder();
        assert_eq!(attach(&runs, "run-1-0-1", first_sink), vec![0]);
        let (second, second_sink) = recorder();
        assert_eq!(attach(&runs, "run-1-0-1", second_sink), vec![0]);

        writer.push(event(1, 0, "x"));

        assert_eq!(seen(&launch), vec![0]);
        assert!(seen(&first).is_empty());
        assert_eq!(seen(&second), vec![1], "only what came after it");
    }

    /// A sink that fails is dropped and never called again; the run goes on
    /// being kept, and a later attachment gets everything.
    #[test]
    fn a_dead_sink_is_dropped_and_the_run_is_still_kept() {
        let runs = KeptRuns::default();
        let calls = Arc::new(Mutex::new(0_u32));
        let counted = Arc::clone(&calls);
        let writer = runs.begin(
            info("run-1-0-1", "p"),
            Box::new(move |_| {
                *counted.lock().expect("count") += 1;
                false
            }),
        );
        for seq in 0..5 {
            writer.push(event(seq, 0, "x"));
        }

        assert_eq!(
            *calls.lock().expect("count"),
            1,
            "called once, then dropped"
        );
        assert_eq!(attach(&runs, "run-1-0-1", quiet()), vec![0, 1, 2, 3, 4]);
    }

    /// S14: a run id that was never kept, or that a newer launch replaced,
    /// is refused and the refused sink is sent nothing.
    #[test]
    fn an_unknown_or_replaced_run_id_is_refused() {
        let runs = KeptRuns::default();
        let (nothing, sink) = recorder();
        assert_eq!(runs.attach("run-1-0-1", sink), Err(NotKept));
        let old = runs.begin(info("run-1-0-1", "p"), quiet());
        old.push(event(0, 0, "x"));
        let (unknown, sink) = recorder();
        assert_eq!(runs.attach("run-9-9-9", sink), Err(NotKept));
        let _new = runs.begin(info("run-1-0-2", "q"), quiet());
        let (replaced, sink) = recorder();
        assert_eq!(runs.attach("run-1-0-1", sink), Err(NotKept));

        assert!(seen(&nothing).is_empty() && seen(&unknown).is_empty());
        assert!(seen(&replaced).is_empty());
        assert_eq!(runs.summary().expect("kept").run_id, "run-1-0-2");
    }

    /// An older run's forwarder, still draining after a newer launch, keeps
    /// sending to its own window and never reaches the newer run.
    #[test]
    fn an_older_forwarder_never_writes_into_the_newer_run() {
        let runs = KeptRuns::default();
        let (old_window, old_sink) = recorder();
        let old = runs.begin(info("run-1-0-1", "p"), old_sink);
        old.push(event(0, 0, "old"));
        let (new_window, new_sink) = recorder();
        let new = runs.begin(info("run-1-0-2", "q"), new_sink);

        old.push(event(1, 0, "old, still draining"));
        drop(old);
        new.push(event(0, 0, "new"));

        assert_eq!(seen(&old_window), vec![0, 1]);
        assert_eq!(seen(&new_window), vec![0]);
        let summary = runs.summary().expect("kept");
        assert_eq!(
            (summary.run_id.as_str(), summary.kept, summary.ended),
            ("run-1-0-2", 1, false)
        );
    }

    /// Everything a `tracing` subscriber wrote while `work` ran, captured
    /// as in `lock_recovery`'s tests (the interest cache is rebuilt, and
    /// the attempt retried until `expected` appears, at most three times).
    fn captured_while(expected: &str, work: impl Fn()) -> String {
        #[derive(Clone, Default)]
        struct Captured(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Captured {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("log").extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut text = String::new();
        for _ in 0..3 {
            let log = Captured::default();
            let writer = log.clone();
            let dispatch = tracing::Dispatch::new(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_max_level(tracing::Level::TRACE)
                    .with_writer(move || writer.clone())
                    .finish(),
            );
            tracing::dispatcher::with_default(&dispatch, || {
                tracing::callsite::rebuild_interest_cache();
                work();
            });
            text = String::from_utf8_lossy(&log.0.lock().expect("log")).into_owned();
            if text.contains(expected) {
                break;
            }
        }
        text
    }

    /// A launch its caller gave up on serves its own window and leaves the
    /// earlier run kept (S13).
    #[test]
    fn an_unkept_run_reaches_its_window_and_leaves_the_earlier_run_kept() {
        let runs = KeptRuns::default();
        let earlier = runs.begin(info("run-1-0-1", "p"), quiet());
        earlier.push(event(0, 0, "x"));
        let (window, sink) = recorder();
        let late = KeptRunWriter::unkept(info("run-1-0-2", "q"), sink);
        late.push(event(0, 0, "x"));
        late.push(state(1));
        assert_eq!(seen(&window), vec![0, 1]);
        assert!(super::lock_run(&late.run).frames.is_empty());
        assert_eq!(attach(&runs, "run-1-0-1", quiet()), vec![0]);
    }

    /// The byte cap is exact, and a replaced run keeps nothing, then or
    /// later, and is freed once its forwarder ends.
    #[test]
    fn the_byte_cap_is_exact_and_a_replaced_run_is_released() {
        let runs = KeptRuns::default();
        let writer = runs.begin(info("run-1-0-1", "one"), quiet());
        let first = event(0, 7, "é");
        let rest = 8 * 1024 * 1024 - bytes_of(&first) - bytes_of(&event(1, 2, ""));
        writer.push(first);
        writer.push(event(1, 2, &"x".repeat(rest)));
        let full = runs.summary().expect("kept");
        assert_eq!((full.kept, full.kept_bytes), (2, 8 * 1024 * 1024));
        let old = Arc::downgrade(&writer.run);
        let _next = runs.begin(info("run-1-0-2", "two"), quiet());
        assert!(super::lock_run(&writer.run).frames.is_empty());
        writer.push(state(2));
        assert!(super::lock_run(&writer.run).frames.is_empty());
        drop(writer);
        assert!(old.upgrade().is_none());
    }

    /// A sink holding a clone of `alive`, so its drop can be seen.
    fn counted_sink(alive: &Arc<()>) -> FrameSink {
        let held = Arc::clone(alive);
        Box::new(move |_| Arc::strong_count(&held) > 0)
    }

    /// The window's channel is released when the run's forwarder ends, as
    /// before the run was kept, and an attachment to an ended run gets its
    /// frames and is released too.
    #[test]
    fn a_finished_run_holds_no_window() {
        let runs = KeptRuns::default();
        let alive = Arc::new(());
        let writer = runs.begin(info("run-1-0-1", "p"), counted_sink(&alive));
        writer.push(event(0, 0, "x"));
        writer.push(state(1));
        drop(writer);
        assert_eq!(Arc::strong_count(&alive), 1, "released at the end");
        let attached = runs.attach("run-1-0-1", counted_sink(&alive));
        assert_eq!(attached.map(|attached| attached.frames.len()), Ok(2));
        assert_eq!(Arc::strong_count(&alive), 1, "nothing live will follow");
    }

    /// A summary read while launches replace the run is always one run's
    /// own: a run that kept a frame is never seen with none.
    #[test]
    fn a_summary_never_shows_a_replaced_run_emptied() {
        let runs = KeptRuns::default();
        let done = std::sync::atomic::AtomicBool::new(false);
        let launch = |n: u64| {
            let writer = runs.begin(info(&format!("run-1-0-{n}"), "p"), Box::new(|_| true));
            writer.push(event(0, 0, "x"));
            drop(writer);
        };
        launch(0);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                (1..20_000).for_each(launch);
                done.store(true, std::sync::atomic::Ordering::Release);
            });
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                let summary = runs.summary().expect("kept");
                assert!(!summary.ended || summary.kept == 1, "{summary:?}");
            }
        });
    }

    /// S13: neither the prompt nor a frame is ever logged, including when a
    /// sink dies, which is logged.
    #[test]
    fn neither_the_prompt_nor_a_frame_reaches_the_log() {
        let log = captured_while("WARN", || {
            let runs = KeptRuns::default();
            let writer = runs.begin(info("run-1-0-1", "PROMPT-MARKER"), Box::new(|_| false));
            writer.push(event(0, 3, "FRAME-MARKER"));
            writer.push(state(1));
            assert_eq!(attach(&runs, "run-1-0-1", quiet()), vec![0, 1]);
            let _ = runs.summary();
        });
        assert!(log.contains("WARN"), "the dead sink was logged: {log}");
        assert!(
            !log.contains("PROMPT-MARKER") && !log.contains("FRAME-MARKER"),
            "{log}"
        );
    }
}
