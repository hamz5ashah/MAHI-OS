//! Pure `#![forbid(unsafe_code)]` round-robin kernel thread scheduler state machine.
//!
//! Decouples all thread lifecycle transitions, ready-queue FIFO rotation, quantum accounting,
//! and context-switch planning from x86_64 assembly so it can be thoroughly unit-tested on
//! the host (`cargo test -p mahi-arch`) before running on bare metal.

/// Compact kernel thread identifier (index into the scheduler's fixed thread table).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ThreadId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Unused,
    Ready,
    Running,
    Exited,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SchedError {
    AlreadyInitialized,
    NotInitialized,
    ThreadTableFull,
    InvalidQuantum,
    NoRunnableThread,
}

/// Thread Control Block (TCB) storing saved interrupt-frame `RSP`, stack bounds,
/// per-thread address space (`CR3`), and Ring-0 kernel stack top (`TSS.RSP0`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ThreadControlBlock {
    pub id: ThreadId,
    pub state: ThreadState,
    pub saved_rsp: u64,
    pub stack_base: u64,
    pub stack_top: u64,
    pub cr3: u64,
    pub rsp0: u64,
    pub is_user: bool,
    pub ticks_run: u64,
}

impl ThreadControlBlock {
    const fn empty(idx: usize) -> Self {
        Self {
            id: ThreadId(idx),
            state: ThreadState::Unused,
            saved_rsp: 0,
            stack_base: 0,
            stack_top: 0,
            cr3: 0,
            rsp0: 0,
            is_user: false,
            ticks_run: 0,
        }
    }
}

/// Decision returned when a cooperative yield, timer preemption, or thread exit switches contexts.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SwitchPlan {
    pub from: ThreadId,
    pub to: ThreadId,
    pub next_rsp: u64,
    pub next_cr3: u64,
    pub next_rsp0: u64,
    pub next_is_user: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SchedulerStats {
    pub total_ticks: u64,
    pub cooperative_switches: u64,
    pub preemptive_switches: u64,
    pub exit_switches: u64,
    pub ready_count: usize,
    pub active_threads: usize,
}

/// Fixed-capacity FIFO round-robin scheduler (no heap allocation required inside IRQ context).
pub struct RoundRobinScheduler<const MAX_THREADS: usize> {
    threads: [ThreadControlBlock; MAX_THREADS],
    ready_queue: [usize; MAX_THREADS],
    q_head: usize,
    q_len: usize,
    current: Option<usize>,
    quantum_ticks: u32,
    quantum_remaining: u32,
    preemption_enabled: bool,
    total_ticks: u64,
    cooperative_switches: u64,
    preemptive_switches: u64,
    exit_switches: u64,
}

impl<const MAX_THREADS: usize> RoundRobinScheduler<MAX_THREADS> {
    pub const fn new(quantum_ticks: u32) -> Self {
        let mut threads = [ThreadControlBlock::empty(0); MAX_THREADS];
        let mut i = 0;
        while i < MAX_THREADS {
            threads[i].id = ThreadId(i);
            i += 1;
        }
        Self {
            threads,
            ready_queue: [0; MAX_THREADS],
            q_head: 0,
            q_len: 0,
            current: None,
            quantum_ticks: if quantum_ticks == 0 { 1 } else { quantum_ticks },
            quantum_remaining: if quantum_ticks == 0 { 1 } else { quantum_ticks },
            preemption_enabled: false,
            total_ticks: 0,
            cooperative_switches: 0,
            preemptive_switches: 0,
            exit_switches: 0,
        }
    }

    /// Register the currently executing bootstrap kernel thread as `ThreadId(0)` (`Running`).
    pub fn init_bootstrap(
        &mut self,
        stack_base: u64,
        stack_top: u64,
        quantum_ticks: u32,
    ) -> Result<ThreadId, SchedError> {
        self.init_bootstrap_with_cr3(stack_base, stack_top, 0, quantum_ticks)
    }

    /// Register the bootstrap kernel thread with its explicit kernel `CR3` physical address.
    pub fn init_bootstrap_with_cr3(
        &mut self,
        stack_base: u64,
        stack_top: u64,
        kernel_cr3: u64,
        quantum_ticks: u32,
    ) -> Result<ThreadId, SchedError> {
        if self.current.is_some() {
            return Err(SchedError::AlreadyInitialized);
        }
        if quantum_ticks == 0 || MAX_THREADS == 0 {
            return Err(SchedError::InvalidQuantum);
        }
        self.quantum_ticks = quantum_ticks;
        self.quantum_remaining = quantum_ticks;
        self.threads[0] = ThreadControlBlock {
            id: ThreadId(0),
            state: ThreadState::Running,
            saved_rsp: 0,
            stack_base,
            stack_top,
            cr3: kernel_cr3,
            rsp0: stack_top,
            is_user: false,
            ticks_run: 0,
        };
        self.current = Some(0);
        Ok(ThreadId(0))
    }

    pub fn set_preemption_enabled(&mut self, enabled: bool) {
        self.preemption_enabled = enabled;
        if enabled {
            self.quantum_remaining = self.quantum_ticks;
        }
    }

    pub const fn preemption_enabled(&self) -> bool {
        self.preemption_enabled
    }

    pub const fn current_thread(&self) -> Option<ThreadId> {
        match self.current {
            Some(idx) => Some(ThreadId(idx)),
            None => None,
        }
    }

    /// Spawn a new ready kernel thread sharing the bootstrap `CR3`.
    pub fn spawn(
        &mut self,
        initial_rsp: u64,
        stack_base: u64,
        stack_top: u64,
    ) -> Result<ThreadId, SchedError> {
        let boot_cr3 = self.threads[0].cr3;
        self.spawn_with_context(initial_rsp, stack_base, stack_top, boot_cr3, stack_top, false)
    }

    /// Spawn a new ready thread (Ring 0 kernel or Ring 3 user) with explicit `cr3`, `rsp0`, and `is_user`.
    /// Reuses `Unused` or `Exited` slots cleanly (never reusing bootstrap slot 0).
    pub fn spawn_with_context(
        &mut self,
        initial_rsp: u64,
        stack_base: u64,
        stack_top: u64,
        cr3: u64,
        rsp0: u64,
        is_user: bool,
    ) -> Result<ThreadId, SchedError> {
        if self.current.is_none() {
            return Err(SchedError::NotInitialized);
        }
        let slot = (1..MAX_THREADS).find(|&i| {
            matches!(
                self.threads[i].state,
                ThreadState::Unused | ThreadState::Exited
            )
        });
        let idx = slot.ok_or(SchedError::ThreadTableFull)?;
        self.threads[idx] = ThreadControlBlock {
            id: ThreadId(idx),
            state: ThreadState::Ready,
            saved_rsp: initial_rsp,
            stack_base,
            stack_top,
            cr3,
            rsp0,
            is_user,
            ticks_run: 0,
        };
        self.enqueue_ready(idx);
        Ok(ThreadId(idx))
    }

    fn enqueue_ready(&mut self, idx: usize) {
        if self.q_len < MAX_THREADS {
            let tail = (self.q_head + self.q_len) % MAX_THREADS;
            self.ready_queue[tail] = idx;
            self.q_len += 1;
        }
    }

    fn dequeue_ready(&mut self) -> Option<usize> {
        if self.q_len == 0 {
            return None;
        }
        let idx = self.ready_queue[self.q_head];
        self.q_head = (self.q_head + 1) % MAX_THREADS;
        self.q_len -= 1;
        Some(idx)
    }

    /// Cooperative voluntary yield: saves `current_rsp`, requeues current at tail of FIFO,
    /// and switches to the next ready thread (if any).
    pub fn yield_current(&mut self, current_rsp: u64) -> Option<SwitchPlan> {
        let cur = self.current?;
        let next = self.dequeue_ready()?;

        self.threads[cur].saved_rsp = current_rsp;
        self.threads[cur].state = ThreadState::Ready;
        self.enqueue_ready(cur);

        self.threads[next].state = ThreadState::Running;
        self.current = Some(next);
        self.quantum_remaining = self.quantum_ticks;
        self.cooperative_switches += 1;

        Some(SwitchPlan {
            from: ThreadId(cur),
            to: ThreadId(next),
            next_rsp: self.threads[next].saved_rsp,
            next_cr3: self.threads[next].cr3,
            next_rsp0: self.threads[next].rsp0,
            next_is_user: self.threads[next].is_user,
        })
    }

    /// Hardware timer tick handler: accounts a tick to the running thread and triggers a
    /// preemptive round-robin switch once `quantum_remaining` hits zero (when enabled).
    pub fn on_timer_tick(&mut self, current_rsp: u64) -> Option<SwitchPlan> {
        self.total_ticks = self.total_ticks.wrapping_add(1);
        let cur = self.current?;
        self.threads[cur].ticks_run = self.threads[cur].ticks_run.wrapping_add(1);

        if !self.preemption_enabled {
            return None;
        }
        if self.quantum_remaining > 1 {
            self.quantum_remaining -= 1;
            return None;
        }
        self.quantum_remaining = self.quantum_ticks;

        let next = self.dequeue_ready()?;

        self.threads[cur].saved_rsp = current_rsp;
        self.threads[cur].state = ThreadState::Ready;
        self.enqueue_ready(cur);

        self.threads[next].state = ThreadState::Running;
        self.current = Some(next);
        self.preemptive_switches += 1;

        Some(SwitchPlan {
            from: ThreadId(cur),
            to: ThreadId(next),
            next_rsp: self.threads[next].saved_rsp,
            next_cr3: self.threads[next].cr3,
            next_rsp0: self.threads[next].rsp0,
            next_is_user: self.threads[next].is_user,
        })
    }

    /// Mark the currently executing thread `Exited` and switch immediately to the next ready thread.
    pub fn exit_current(&mut self) -> Result<SwitchPlan, SchedError> {
        let cur = self.current.ok_or(SchedError::NotInitialized)?;
        let next = self.dequeue_ready().ok_or(SchedError::NoRunnableThread)?;

        self.threads[cur].state = ThreadState::Exited;
        self.threads[cur].saved_rsp = 0;

        self.threads[next].state = ThreadState::Running;
        self.current = Some(next);
        self.quantum_remaining = self.quantum_ticks;
        self.exit_switches += 1;

        Ok(SwitchPlan {
            from: ThreadId(cur),
            to: ThreadId(next),
            next_rsp: self.threads[next].saved_rsp,
            next_cr3: self.threads[next].cr3,
            next_rsp0: self.threads[next].rsp0,
            next_is_user: self.threads[next].is_user,
        })
    }

    /// Returns true when a specific thread has reached `ThreadState::Exited`.
    pub fn is_exited(&self, id: ThreadId) -> bool {
        id.0 < MAX_THREADS && self.threads[id.0].state == ThreadState::Exited
    }

    /// Returns true when no non-bootstrap worker threads remain `Ready` or `Running`.
    pub fn all_workers_exited(&self) -> bool {
        (1..MAX_THREADS).all(|i| {
            matches!(
                self.threads[i].state,
                ThreadState::Unused | ThreadState::Exited
            )
        })
    }

    pub fn thread_info(&self, id: ThreadId) -> Option<ThreadControlBlock> {
        self.threads.get(id.0).copied()
    }

    pub fn stats(&self) -> SchedulerStats {
        let active_threads = self
            .threads
            .iter()
            .filter(|t| matches!(t.state, ThreadState::Ready | ThreadState::Running))
            .count();
        SchedulerStats {
            total_ticks: self.total_ticks,
            cooperative_switches: self.cooperative_switches,
            preemptive_switches: self.preemptive_switches,
            exit_switches: self.exit_switches,
            ready_count: self.q_len,
            active_threads,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooperative_round_robin_rotates_fairly_and_exits() {
        let mut sched = RoundRobinScheduler::<8>::new(2);
        let boot = sched.init_bootstrap(0x1000, 0x9000, 2).unwrap();
        assert_eq!(boot, ThreadId(0));

        let t1 = sched.spawn(0xA000, 0x8000, 0xA000).unwrap();
        let t2 = sched.spawn(0xC000, 0xB000, 0xC000).unwrap();
        assert_eq!(t1, ThreadId(1));
        assert_eq!(t2, ThreadId(2));
        assert!(!sched.all_workers_exited());

        // boot -> t1 -> t2 -> boot
        let p1 = sched.yield_current(0x8F00).unwrap();
        assert_eq!((p1.from, p1.to, p1.next_rsp), (boot, t1, 0xA000));

        let p2 = sched.yield_current(0x9F00).unwrap();
        assert_eq!((p2.from, p2.to, p2.next_rsp), (t1, t2, 0xC000));

        let p3 = sched.yield_current(0xBF00).unwrap();
        assert_eq!((p3.from, p3.to, p3.next_rsp), (t2, boot, 0x8F00));

        // Switch back to t1 and exit t1 -> should switch to t2
        let _ = sched.yield_current(0x8EE0).unwrap();
        let pe1 = sched.exit_current().unwrap();
        assert_eq!((pe1.from, pe1.to), (t1, t2));
        assert!(sched.is_exited(t1));

        // Exit t2 -> returns to boot
        let pe2 = sched.exit_current().unwrap();
        assert_eq!((pe2.from, pe2.to), (t2, boot));
        assert!(sched.all_workers_exited());
        assert_eq!(sched.stats().cooperative_switches, 4);
        assert_eq!(sched.stats().exit_switches, 2);
    }

    #[test]
    fn preemptive_timer_respects_quantum_and_preemption_flag() {
        let mut sched = RoundRobinScheduler::<4>::new(2);
        let boot = sched.init_bootstrap(0x1000, 0x5000, 2).unwrap();
        let w1 = sched.spawn(0x7000, 0x6000, 0x7000).unwrap();
        let w2 = sched.spawn(0x9000, 0x8000, 0x9000).unwrap();

        // While preemption is disabled, ticks accumulate without switching
        assert_eq!(sched.on_timer_tick(0x4F00), None);
        assert_eq!(sched.on_timer_tick(0x4F00), None);
        assert_eq!(sched.current_thread(), Some(boot));
        assert_eq!(sched.stats().total_ticks, 2);

        // Enable preemption with quantum = 2 ticks
        sched.set_preemption_enabled(true);
        assert_eq!(sched.on_timer_tick(0x4EE0), None); // remaining 2 -> 1
        let sw1 = sched.on_timer_tick(0x4ED0).unwrap(); // remaining 1 -> switch boot -> w1
        assert_eq!((sw1.from, sw1.to, sw1.next_rsp), (boot, w1, 0x7000));

        assert_eq!(sched.on_timer_tick(0x6F00), None);
        let sw2 = sched.on_timer_tick(0x6EE0).unwrap(); // w1 -> w2
        assert_eq!((sw2.from, sw2.to, sw2.next_rsp), (w1, w2, 0x9000));

        assert_eq!(sched.on_timer_tick(0x8F00), None);
        let sw3 = sched.on_timer_tick(0x8EE0).unwrap(); // w2 -> boot
        assert_eq!((sw3.from, sw3.to, sw3.next_rsp), (w2, boot, 0x4ED0));
        assert_eq!(sched.stats().preemptive_switches, 3);
    }

    #[test]
    fn rejects_table_overflow_and_reuses_exited_slots() {
        let mut sched = RoundRobinScheduler::<3>::new(1);
        sched.init_bootstrap(0x1000, 0x2000, 1).unwrap();
        let t1 = sched.spawn(0x3000, 0x2000, 0x3000).unwrap();
        let _t2 = sched.spawn(0x4000, 0x3000, 0x4000).unwrap();
        assert_eq!(sched.spawn(0x5000, 0x4000, 0x5000), Err(SchedError::ThreadTableFull));

        // Switch to t1 and exit it -> slot 1 becomes reusable
        let _ = sched.yield_current(0x1F00).unwrap();
        let _ = sched.exit_current().unwrap();
        let t3 = sched.spawn(0x6000, 0x5000, 0x6000).unwrap();
        assert_eq!(t3, t1);
    }

    #[test]
    fn ring3_user_threads_carry_distinct_cr3_and_rsp0_across_preemption() {
        let mut sched = RoundRobinScheduler::<4>::new(1);
        let boot = sched
            .init_bootstrap_with_cr3(0xFFFF_9000_0000_1000, 0xFFFF_9000_0001_1000, 0x10_0000, 1)
            .unwrap();
        let u1 = sched
            .spawn_with_context(
                0xFFFF_9000_0010_3F50,
                0xFFFF_9000_0010_1000,
                0xFFFF_9000_0010_5000,
                0x20_0000,
                0xFFFF_9000_0010_5000,
                true,
            )
            .unwrap();
        let u2 = sched
            .spawn_with_context(
                0xFFFF_9000_0012_3F50,
                0xFFFF_9000_0012_1000,
                0xFFFF_9000_0012_5000,
                0x30_0000,
                0xFFFF_9000_0012_5000,
                true,
            )
            .unwrap();

        sched.set_preemption_enabled(true);
        let p1 = sched.on_timer_tick(0xFFFF_9000_0001_0E00).unwrap();
        assert_eq!(
            (p1.from, p1.to, p1.next_cr3, p1.next_rsp0, p1.next_is_user),
            (boot, u1, 0x20_0000, 0xFFFF_9000_0010_5000, true)
        );

        let p2 = sched.on_timer_tick(0xFFFF_9000_0010_4F00).unwrap();
        assert_eq!(
            (p2.from, p2.to, p2.next_cr3, p2.next_rsp0, p2.next_is_user),
            (u1, u2, 0x30_0000, 0xFFFF_9000_0012_5000, true)
        );

        let p3 = sched.on_timer_tick(0xFFFF_9000_0012_4F00).unwrap();
        assert_eq!(
            (p3.from, p3.to, p3.next_cr3, p3.next_rsp0, p3.next_is_user),
            (u2, boot, 0x10_0000, 0xFFFF_9000_0001_1000, false)
        );
    }
}
