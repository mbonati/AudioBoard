//! Runs the nodes of one pass on several cores.
//!
//! A [`Schedule`] (built on the UI thread with the topology) knows which
//! nodes read which: each node waits for the distinct nodes it reads, and
//! becomes ready when the last of them is done. A [`Pool`] of worker
//! threads, made once, takes ready nodes off a lock-free queue alongside the
//! audio thread itself: whoever finishes a node's last source goes on with
//! that node (its inputs are still in cache) and queues any other node it
//! made ready. Nothing in a pass allocates, locks or blocks; workers spin
//! for a moment after a pass, then park until the next callback wakes them.
//!
//! Each node computes exactly what it would on one thread (it sees the same
//! inputs), and whatever combines several nodes' outputs (the device mix) is
//! summed afterwards in topological order, so the result is sample-identical.

use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// An empty place in the ready queue.
const EMPTY: u32 = u32::MAX;

/// Workers keep spinning this long after a pass before they park: the next
/// pass of the same callback (a song change splits one) starts at once.
const SPIN: Duration = Duration::from_micros(200);

/// Who reads whom, for one topology (see the module documentation).
#[derive(Default)]
pub struct Schedule {
    /// Distinct earlier nodes each node reads.
    deps: Box<[u32]>,
    /// The nodes reading node `i`: `readers[start[i]..start[i + 1]]`.
    start: Box<[u32]>,
    readers: Box<[u32]>,
    /// Most nodes that can run at the same time (the widest level of the
    /// graph): 1 for a single chain, which gains nothing from more cores.
    width: usize,
    /// Per pass: sources each node still waits for, and the ready queue.
    pending: Box<[AtomicU32]>,
    queue: Box<[AtomicU32]>,
}

impl Schedule {
    /// `sources[i]`: the nodes node `i` reads, all before `i` (duplicates
    /// allowed).
    pub fn new(sources: &[Vec<u32>]) -> Self {
        let n = sources.len();
        let mut deps = vec![0u32; n];
        let mut readers: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut level = vec![0usize; n];
        for (i, srcs) in sources.iter().enumerate() {
            let mut distinct: Vec<u32> =
                srcs.iter().copied().filter(|&s| (s as usize) < i).collect();
            distinct.sort_unstable();
            distinct.dedup();
            deps[i] = distinct.len() as u32;
            for &s in &distinct {
                readers[s as usize].push(i as u32);
                level[i] = level[i].max(level[s as usize] + 1);
            }
        }
        let mut per_level = vec![0usize; n + 1];
        for &l in &level {
            per_level[l] += 1;
        }
        let mut start = Vec::with_capacity(n + 1);
        let mut flat = Vec::new();
        for r in &readers {
            start.push(flat.len() as u32);
            flat.extend_from_slice(r);
        }
        start.push(flat.len() as u32);
        Self {
            deps: deps.into(),
            start: start.into(),
            readers: flat.into(),
            width: per_level.into_iter().max().unwrap_or(0),
            pending: (0..n).map(|_| AtomicU32::new(0)).collect(),
            queue: (0..n).map(|_| AtomicU32::new(EMPTY)).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.deps.len()
    }

    pub fn width(&self) -> usize {
        self.width
    }

    fn readers(&self, i: usize) -> &[u32] {
        &self.readers[self.start[i] as usize..self.start[i + 1] as usize]
    }
}

/// One pass being run: lives on the audio thread's stack while workers
/// may look at it (see [`Claim::run`]).
struct Job<'a, S> {
    schedule: &'a Schedule,
    run: &'a (dyn Fn(usize, &mut S) + Sync + 'a),
    /// Next queue place to take, and places filled (or being filled).
    head: AtomicUsize,
    tail: AtomicUsize,
    /// Nodes done.
    done: AtomicUsize,
    /// Time spent running nodes, all threads together.
    work_ns: AtomicU64,
    /// Threads that ran at least one node.
    cores: AtomicUsize,
    /// A node panicked: the pass still ends (its readers run on what it
    /// left), then the engine panics as it would on one thread.
    panicked: AtomicBool,
}

impl<S> Job<'_, S> {
    fn push(&self, i: u32) {
        let t = self.tail.fetch_add(1, Ordering::AcqRel);
        self.schedule.queue[t].store(i, Ordering::Release);
    }

    fn pop(&self) -> Option<usize> {
        loop {
            let h = self.head.load(Ordering::Acquire);
            if h >= self.tail.load(Ordering::Acquire) {
                return None;
            }
            if self
                .head
                .compare_exchange_weak(h, h + 1, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                // The place is ours; its node is being written (a few
                // instructions away at most).
                loop {
                    let v = self.schedule.queue[h].load(Ordering::Acquire);
                    if v != EMPTY {
                        return Some(v as usize);
                    }
                    std::hint::spin_loop();
                }
            }
        }
    }

    /// Runs `first`, then each node it was the last source of (one goes
    /// on here, the others to the queue).
    fn chain(&self, first: usize, scratch: &mut S) {
        let mut next = Some(first);
        while let Some(i) = next.take() {
            let run = AssertUnwindSafe(|| (self.run)(i, &mut *scratch));
            if catch_unwind(run).is_err() {
                self.panicked.store(true, Ordering::Relaxed);
            }
            for &r in self.schedule.readers(i) {
                if self.schedule.pending[r as usize].fetch_sub(1, Ordering::AcqRel) == 1 {
                    match next {
                        None => next = Some(r as usize),
                        Some(_) => self.push(r),
                    }
                }
            }
            self.done.fetch_add(1, Ordering::Release);
        }
    }

    /// Takes ready nodes until every node of the pass is done.
    fn work(&self, scratch: &mut S) {
        let n = self.schedule.len();
        let mut busy = 0u64;
        while self.done.load(Ordering::Acquire) < n {
            match self.pop() {
                Some(i) => {
                    let t = Instant::now();
                    self.chain(i, scratch);
                    busy += t.elapsed().as_nanos() as u64;
                }
                None => std::hint::spin_loop(),
            }
        }
        self.work_ns.fetch_add(busy, Ordering::Relaxed);
        if busy > 0 {
            self.cores.fetch_add(1, Ordering::Relaxed);
        }
    }
}

struct Worker {
    parked: AtomicBool,
    thread: OnceLock<Thread>,
}

struct Shared {
    /// The pass being run (a `*const Job<S>`), valid while `active`.
    job: AtomicPtr<()>,
    generation: AtomicU64,
    active: AtomicBool,
    /// Workers looking at the job.
    inside: AtomicUsize,
    /// An engine is using the pool (another one, say a second engine in
    /// the tests, renders on its own thread meanwhile).
    claimed: AtomicBool,
    workers: Box<[Worker]>,
}

impl Shared {
    fn wake(&self) {
        for w in self.workers.iter() {
            if w.parked.swap(false, Ordering::SeqCst)
                && let Some(t) = w.thread.get()
            {
                t.unpark();
            }
        }
    }
}

/// Worker threads, made once, each with its own scratch `S`.
pub struct Pool<S> {
    shared: Arc<Shared>,
    _scratch: PhantomData<fn() -> S>,
}

impl<S: Send + 'static> Pool<S> {
    /// Starts `workers` threads (real-time priority where the system
    /// allows), each making its scratch with `make`.
    pub fn new(workers: usize, make: fn() -> S) -> Self {
        let shared = Arc::new(Shared {
            job: AtomicPtr::new(std::ptr::null_mut()),
            generation: AtomicU64::new(0),
            active: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
            claimed: AtomicBool::new(false),
            workers: (0..workers)
                .map(|_| Worker {
                    parked: AtomicBool::new(false),
                    thread: OnceLock::new(),
                })
                .collect(),
        });
        for index in 0..workers {
            let s = shared.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("audioboard-dsp-{index}"))
                .spawn(move || worker::<S>(s, index, make()));
            if let Ok(handle) = spawned {
                let _ = shared.workers[index].thread.set(handle.thread().clone());
            }
        }
        Self {
            shared,
            _scratch: PhantomData,
        }
    }

    pub fn workers(&self) -> usize {
        self.shared.workers.len()
    }

    /// Lets parked workers start spinning, ahead of a pass about to come.
    pub fn wake(&self) {
        self.shared.wake();
    }

    /// The pool for this engine, unless another engine is using it.
    pub fn claim(&self) -> Option<Claim<'_, S>> {
        self.shared
            .claimed
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Claim { pool: self })
    }
}

/// The pool, held by one engine for one pass.
pub struct Claim<'a, S> {
    pool: &'a Pool<S>,
}

impl<S: Send + 'static> Claim<'_, S> {
    /// Runs every node of `schedule` (`run(i, scratch)`), on this thread
    /// (with `scratch`) and the workers; returns when all are done, with the
    /// time spent in nodes, all threads together, and how many threads ran
    /// nodes.
    pub fn run(
        &self,
        schedule: &Schedule,
        scratch: &mut S,
        run: &(dyn Fn(usize, &mut S) + Sync),
    ) -> (Duration, usize) {
        let shared = &*self.pool.shared;
        for (p, &d) in schedule.pending.iter().zip(schedule.deps.iter()) {
            p.store(d, Ordering::Relaxed);
        }
        for q in schedule.queue.iter() {
            q.store(EMPTY, Ordering::Relaxed);
        }
        let job = Job {
            schedule,
            run,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            work_ns: AtomicU64::new(0),
            cores: AtomicUsize::new(0),
            panicked: AtomicBool::new(false),
        };
        for (i, &d) in schedule.deps.iter().enumerate() {
            if d == 0 {
                job.push(i as u32);
            }
        }
        shared
            .job
            .store(&job as *const Job<S> as *mut (), Ordering::Release);
        shared.generation.fetch_add(1, Ordering::SeqCst);
        shared.active.store(true, Ordering::SeqCst);
        shared.wake();
        job.work(scratch);
        // Every node is done; wait for the workers to let go of the job
        // (it is on this stack).
        shared.active.store(false, Ordering::SeqCst);
        while shared.inside.load(Ordering::SeqCst) != 0 {
            std::hint::spin_loop();
        }
        if job.panicked.load(Ordering::Relaxed) {
            panic!("a node panicked while rendering");
        }
        (
            Duration::from_nanos(job.work_ns.load(Ordering::Relaxed)),
            job.cores.load(Ordering::Relaxed).max(1),
        )
    }
}

impl<S> Drop for Claim<'_, S> {
    fn drop(&mut self) {
        self.pool.shared.claimed.store(false, Ordering::Release);
    }
}

fn worker<S>(shared: Arc<Shared>, index: usize, mut scratch: S) {
    realtime::promote();
    let me = &shared.workers[index];
    let mut seen = shared.generation.load(Ordering::Relaxed);
    let mut idle_since = Instant::now();
    let mut spins = 0u32;
    loop {
        let generation = shared.generation.load(Ordering::SeqCst);
        if generation != seen && shared.active.load(Ordering::SeqCst) {
            shared.inside.fetch_add(1, Ordering::SeqCst);
            // Checked again now that the engine waits for us to leave.
            if shared.active.load(Ordering::SeqCst) {
                seen = generation;
                // SAFETY: while `active`, `job` points at the running
                // pass's `Job<S>` (this pool's `S`), which outlives it: the
                // engine waits for `inside` to drop to zero first.
                let job = unsafe { &*(shared.job.load(Ordering::Acquire) as *const Job<S>) };
                let _ftz = super::engine::FlushDenormals::new();
                job.work(&mut scratch);
            }
            shared.inside.fetch_sub(1, Ordering::SeqCst);
            idle_since = Instant::now();
            continue;
        }
        spins += 1;
        if !spins.is_multiple_of(64) || idle_since.elapsed() < SPIN {
            std::hint::spin_loop();
            continue;
        }
        // Park; announced first, and the generation checked again, so a
        // wake between the check and the park isn't lost (an unpark before
        // `park` makes it return at once).
        me.parked.store(true, Ordering::SeqCst);
        if shared.generation.load(Ordering::SeqCst) == seen || !shared.active.load(Ordering::SeqCst)
        {
            std::thread::park();
        }
        me.parked.store(false, Ordering::SeqCst);
        idle_since = Instant::now();
    }
}

/// Threads the engine can use, the audio thread included: the performance
/// cores (slower efficiency cores would hold the others up), at most 8.
pub fn default_threads() -> usize {
    let cores = realtime::performance_cores()
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)));
    cores.clamp(1, 8)
}

#[cfg(target_os = "macos")]
mod realtime {
    use std::ffi::{c_char, c_int, c_void};

    #[repr(C)]
    struct TimeConstraint {
        period: u32,
        computation: u32,
        constraint: u32,
        preemptible: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }

    const THREAD_TIME_CONSTRAINT_POLICY: u32 = 2;
    const THREAD_TIME_CONSTRAINT_POLICY_COUNT: u32 = 4;

    unsafe extern "C" {
        fn mach_timebase_info(info: *mut Timebase) -> c_int;
        fn pthread_self() -> *mut c_void;
        fn pthread_mach_thread_np(thread: *mut c_void) -> u32;
        fn thread_policy_set(thread: u32, flavor: u32, info: *mut u32, count: u32) -> c_int;
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            old_len: *mut usize,
            new: *mut c_void,
            new_len: usize,
        ) -> c_int;
    }

    /// Makes the calling thread a time-constraint (real-time) thread, as
    /// Core Audio's own: scheduled ahead of ordinary threads, on the
    /// performance cores.
    pub fn promote() {
        let mut tb = Timebase::default();
        // SAFETY: plain Mach calls on this thread, with valid pointers.
        unsafe {
            if mach_timebase_info(&mut tb) != 0 || tb.numer == 0 {
                return;
            }
            let ticks = |ns: u64| (ns * tb.denom as u64 / tb.numer as u64) as u32;
            let mut policy = TimeConstraint {
                period: ticks(10_000_000),
                computation: ticks(5_000_000),
                constraint: ticks(10_000_000),
                preemptible: 1,
            };
            thread_policy_set(
                pthread_mach_thread_np(pthread_self()),
                THREAD_TIME_CONSTRAINT_POLICY,
                &mut policy as *mut TimeConstraint as *mut u32,
                THREAD_TIME_CONSTRAINT_POLICY_COUNT,
            );
        }
    }

    pub fn performance_cores() -> Option<usize> {
        let mut n: c_int = 0;
        let mut len = std::mem::size_of::<c_int>();
        // SAFETY: a valid NUL-terminated name and an int-sized buffer.
        let ok = unsafe {
            sysctlbyname(
                c"hw.perflevel0.physicalcpu".as_ptr(),
                &mut n as *mut c_int as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        (ok && n > 0).then_some(n as usize)
    }
}

#[cfg(not(target_os = "macos"))]
mod realtime {
    /// Ordinary priority elsewhere (Linux would need rtkit).
    pub fn promote() {}

    pub fn performance_cores() -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_counts_distinct_sources_and_width() {
        // 0 → 2, 1 → 2 (twice), 2 → 3; 0 and 1 side by side.
        let s = Schedule::new(&[vec![], vec![], vec![0, 1, 1], vec![2]]);
        assert_eq!(&*s.deps, &[0, 0, 2, 1]);
        assert_eq!(s.readers(0), &[2]);
        assert_eq!(s.readers(1), &[2]);
        assert_eq!(s.readers(2), &[3]);
        assert_eq!(s.width(), 2);
    }

    #[test]
    fn pool_runs_every_node_after_its_sources() {
        let pool = Pool::new(3, || 0usize);
        // A wide graph: 64 roots, each read by one of 8 joins, read by one end.
        let mut sources = vec![Vec::new(); 64];
        for j in 0..8 {
            sources.push((j * 8..j * 8 + 8).collect());
        }
        sources.push((64..72).collect());
        let schedule = Schedule::new(&sources);
        let stamps: Vec<AtomicU32> = (0..sources.len()).map(|_| AtomicU32::new(0)).collect();
        let clock = AtomicU32::new(1);
        let mut scratch = 0usize;
        for _ in 0..200 {
            for s in &stamps {
                s.store(0, Ordering::Relaxed);
            }
            let claim = pool.claim().expect("pool free");
            claim.run(&schedule, &mut scratch, &|i, count: &mut usize| {
                *count += 1;
                stamps[i].store(clock.fetch_add(1, Ordering::SeqCst), Ordering::SeqCst);
            });
            for (i, srcs) in sources.iter().enumerate() {
                let t = stamps[i].load(Ordering::SeqCst);
                assert!(t > 0, "node {i} not run");
                for &s in srcs {
                    assert!(stamps[s as usize].load(Ordering::SeqCst) < t);
                }
            }
        }
        assert!(pool.claim().is_some());
    }

    #[test]
    fn a_node_panicking_on_any_thread_ends_the_pass_and_panics_after() {
        let pool = Pool::new(2, || ());
        let schedule = Schedule::new(&[vec![], vec![], vec![0, 1], vec![2]]);
        let ran = AtomicU32::new(0);
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
            let claim = pool.claim().unwrap();
            claim.run(&schedule, &mut (), &|i, _: &mut ()| {
                ran.fetch_add(1, Ordering::SeqCst);
                assert_ne!(i, 1, "node 1 fails");
            });
        }));
        assert!(result.is_err());
        assert_eq!(
            ran.load(Ordering::SeqCst),
            4,
            "the pass still ran every node"
        );
        assert!(pool.claim().is_some(), "and let go of the pool");
    }
}
