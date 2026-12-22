#![no_std]
#![no_main]

#[path = "../common/mod.rs"]
mod common;
mod queries;

use common::{fs, print, process, syscall::*};
use core::{
    ffi::CStr,
    fmt::{self, Write},
};
use queries::{
    DIM, EF_SEARCH, ENTRY_NODE, EXPECTED_CHECKSUM, EXPECTED_RECALL_HITS, HUB_COUNT, MAGIC,
    MAX_DEGREE, NODE_BYTES, NUM_NODES, QUERIES, Query, SUPER_HUB_COUNT, TOP_K, UNUSED_NEIGHBOR,
};

const TARGET: &CStr = c"/mnt/fatbench";
const MAX_CACHE_BLOCKS: usize = 16_384;
const MAX_FRONTIER: usize = 64;
const MAX_L0_DEG: usize = 12;

#[derive(Clone, Copy)]
enum Mode {
    B1Lru,
    B2LruExt,
    B3TwoQExt,
    B4SlruFadvExt,
}

impl Mode {
    const ALL: [Self; 4] = [
        Self::B1Lru,
        Self::B2LruExt,
        Self::B3TwoQExt,
        Self::B4SlruFadvExt,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::B1Lru => "b1_lru",
            Self::B2LruExt => "b2_lru_ext",
            Self::B3TwoQExt => "b3_2q_ext",
            Self::B4SlruFadvExt => "b4_slru_fadv_ext",
        }
    }

    fn policy(self) -> &'static [u8] {
        match self {
            Self::B1Lru | Self::B2LruExt => b"lru\n",
            Self::B3TwoQExt => b"2q\n",
            Self::B4SlruFadvExt => b"slru\n",
        }
    }

    fn extents(self) -> &'static [u8] {
        match self {
            Self::B1Lru => b"0\n",
            Self::B2LruExt | Self::B3TwoQExt | Self::B4SlruFadvExt => b"1\n",
        }
    }

    fn fadvise(self) -> bool {
        matches!(self, Self::B4SlruFadvExt)
    }

    fn blocks(self, base_cap: usize) -> usize {
        match self {
            Self::B1Lru => base_cap,
            Self::B2LruExt | Self::B4SlruFadvExt => base_cap.saturating_sub(1),
            Self::B3TwoQExt => base_cap.saturating_sub(17),
        }
    }
}

#[derive(Clone, Copy)]
enum Suite {
    Ablation,
    Curve,
    All,
}

struct Config<'a> {
    dev: &'a str,
    file: &'a str,
    suite: Suite,
    rounds: usize,
    b1: usize,
    curve_rounds: usize,
    schedule: &'a str,
}

impl<'a> Config<'a> {
    fn parse(args: &[&'a CStr]) -> Result<Self> {
        let mut config = Self {
            dev: "vda",
            file: "hnsw.idx",
            suite: Suite::Ablation,
            rounds: 7,
            b1: 512,
            curve_rounds: 3,
            schedule: "64,128,137,256,512",
        };
        for arg in args {
            let (flag, value) = arg
                .to_str()
                .map_err(|_| EINVAL)?
                .split_once('=')
                .ok_or(EINVAL)?;
            match flag {
                "--dev" => config.dev = value.strip_prefix("/dev/").unwrap_or(value),
                "--file" => config.file = value,
                "--suite" => {
                    config.suite = match value {
                        "ablation" => Suite::Ablation,
                        "curve" => Suite::Curve,
                        "all" => Suite::All,
                        _ => return Err(EINVAL),
                    }
                }
                "--rounds" => config.rounds = decimal(value)?,
                "--b1" => config.b1 = capacity(value)?,
                "--curve-rounds" => config.curve_rounds = decimal(value)?,
                "--schedule" => config.schedule = value,
                _ => return Err(EINVAL),
            }
        }
        if config.dev.is_empty()
            || config.dev.contains('/')
            || config.file.is_empty()
            || config.file.contains('/')
            || config.rounds == 0
            || config.curve_rounds == 0
        {
            return Err(EINVAL);
        }
        Ok(config)
    }
}

struct Paths<'a> {
    device: &'a CStr,
    file: &'a CStr,
    capacity: &'a CStr,
    policy: &'a CStr,
    extents: &'a CStr,
    reset: &'a CStr,
    stats: &'a CStr,
}

struct Text<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> Text<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl Write for Text<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        if end > self.buf.len() {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

fn decimal(raw: &str) -> Result<usize> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EINVAL);
    }
    raw.parse().map_err(|_| EINVAL)
}

fn capacity(raw: &str) -> Result<usize> {
    let val = decimal(raw)?;
    if val > MAX_CACHE_BLOCKS {
        return Err(EINVAL);
    }
    Ok(val)
}

fn write_all(fd: usize, mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let n = write(fd, bytes)?;
        if n == 0 {
            return Err(EIO);
        }
        bytes = &bytes[n..];
    }
    Ok(())
}

fn control(path: &CStr, value: &[u8]) -> Result<()> {
    let fd = open(path, O_WRONLY | O_TRUNC, 0)?;
    let res = write_all(fd, value);
    let closed = close(fd);
    res?;
    closed?;
    Ok(())
}

fn monotonic_ns() -> Result<u64> {
    let mut ts = Timespec::default();
    clock_gettime(CLOCK_MONOTONIC, &mut ts)?;
    Ok((ts.sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(ts.nsec as u64))
}

fn stat_value(text: &str, key: &str) -> Result<u64> {
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=')
            && k == key
        {
            return v.parse().map_err(|_| EIO);
        }
    }
    Err(EIO)
}

fn sort_latency(samples: &mut [u64]) {
    let mut gap = samples.len() / 2;
    while gap != 0 {
        for index in gap..samples.len() {
            let value = samples[index];
            let mut position = index;
            while position >= gap && samples[position - gap] > value {
                samples[position] = samples[position - gap];
                position -= gap;
            }
            samples[position] = value;
        }
        gap /= 2;
    }
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn read_f32_le(buf: &[u8], off: usize) -> f32 {
    f32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[inline(always)]
fn mix_u64(checksum: &mut u64, word: u64) {
    *checksum = (*checksum ^ word).wrapping_mul(0x100000001b3);
}

fn fetch_node(fd: usize, nid: u32, buf: &mut [u8; NODE_BYTES], checksum: &mut u64) -> Result<()> {
    let target_off = u64::from(nid) * NODE_BYTES as u64;
    let mut done = 0usize;
    while done < NODE_BYTES {
        let n = pread64(fd, &mut buf[done..], target_off + done as u64)?;
        if n == 0 {
            return Err(EIO);
        }
        done += n;
    }
    if read_u32_le(buf, 0) != MAGIC || read_u32_le(buf, 8) != nid {
        return Err(EIO);
    }
    mix_u64(checksum, u64::from(nid));
    let mut off = 0usize;
    while off < NODE_BYTES {
        let word = u64::from_le_bytes([
            buf[off],
            buf[off + 1],
            buf[off + 2],
            buf[off + 3],
            buf[off + 4],
            buf[off + 5],
            buf[off + 6],
            buf[off + 7],
        ]);
        mix_u64(checksum, word);
        off += 8;
    }
    Ok(())
}

fn l2_dist_sq(query: &[f32; DIM], node_buf: &[u8; NODE_BYTES]) -> f32 {
    let mut sum = 0.0f32;
    for i in 0..DIM {
        let diff = read_f32_le(node_buf, 16 + i * 4) - query[i];
        sum += diff * diff;
    }
    sum
}

fn parse_neighbors(node_buf: &[u8; NODE_BYTES], out: &mut [u32; MAX_DEGREE]) {
    for i in 0..MAX_DEGREE {
        out[i] = read_u32_le(node_buf, 272 + i * 4);
    }
}

#[derive(Clone, Copy)]
struct FrontierEntry {
    dist: f32,
    deg: u8,
    nbrs: [u32; MAX_L0_DEG],
}

impl FrontierEntry {
    const EMPTY: Self = Self {
        dist: 0.0,
        deg: 0,
        nbrs: [UNUSED_NEIGHBOR; MAX_L0_DEG],
    };

    fn from_raw(dist: f32, raw_nbrs: &[u32; MAX_DEGREE]) -> Self {
        let mut entry = Self {
            dist,
            deg: 0,
            nbrs: [UNUSED_NEIGHBOR; MAX_L0_DEG],
        };
        for &nb in raw_nbrs {
            if nb != UNUSED_NEIGHBOR && nb >= HUB_COUNT && (entry.deg as usize) < MAX_L0_DEG {
                entry.nbrs[entry.deg as usize] = nb;
                entry.deg += 1;
            }
        }
        entry
    }
}

struct QueryStats {
    fetches: u64,
    l1_fetches: u64,
    l0_fetches: u64,
    recall_hits: usize,
    latency_ns: u64,
}

fn visit(visited: &mut [u8; NUM_NODES / 8], nid: u32) -> bool {
    let idx = nid as usize;
    let byte = idx / 8;
    let mask = 1u8 << (idx % 8);
    if visited[byte] & mask != 0 {
        return false;
    }
    visited[byte] |= mask;
    true
}

fn insert_beam(beam: &mut [(f32, u32); EF_SEARCH], len: &mut usize, dist: f32, nid: u32) {
    if *len < EF_SEARCH {
        beam[*len] = (dist, nid);
        *len += 1;
    } else if dist < beam[EF_SEARCH - 1].0 {
        beam[EF_SEARCH - 1] = (dist, nid);
    } else {
        return;
    }
    let mut i = *len - 1;
    while i > 0 && beam[i].0 < beam[i - 1].0 {
        beam.swap(i, i - 1);
        i -= 1;
    }
}

fn push_frontier(
    frontier: &mut [FrontierEntry; MAX_FRONTIER],
    len: &mut usize,
    entry: FrontierEntry,
) {
    if *len < MAX_FRONTIER {
        frontier[*len] = entry;
        *len += 1;
        return;
    }
    let mut worst = 0;
    for i in 1..*len {
        if frontier[i].dist > frontier[worst].dist {
            worst = i;
        }
    }
    if entry.dist < frontier[worst].dist {
        frontier[worst] = entry;
    }
}

fn pop_frontier_min(
    frontier: &mut [FrontierEntry; MAX_FRONTIER],
    len: &mut usize,
) -> Option<FrontierEntry> {
    if *len == 0 {
        return None;
    }
    let mut best = 0;
    for i in 1..*len {
        if frontier[i].dist < frontier[best].dist {
            best = i;
        }
    }
    let entry = frontier[best];
    *len -= 1;
    frontier[best] = frontier[*len];
    Some(entry)
}

fn run_query(
    fd: usize,
    query: &Query,
    node_buf: &mut [u8; NODE_BYTES],
    checksum: &mut u64,
) -> Result<QueryStats> {
    let start = monotonic_ns()?;
    let mut visited = [0u8; NUM_NODES / 8];
    let mut l1_fetches = 0u64;
    let mut l0_fetches = 0u64;
    let mut raw_nbrs = [UNUSED_NEIGHBOR; MAX_DEGREE];
    let mut entry_nbrs = [UNUSED_NEIGHBOR; MAX_DEGREE];

    // Step 1 (L2): evaluate super-hub 0 and its super-hub neighbors (< SUPER_HUB_COUNT).
    visit(&mut visited, ENTRY_NODE);
    fetch_node(fd, ENTRY_NODE, node_buf, checksum)?;
    l1_fetches += 1;
    let mut best_sd = l2_dist_sq(&query.vec, node_buf);
    parse_neighbors(node_buf, &mut entry_nbrs);
    let mut best_sh_nbrs = entry_nbrs;

    for &raw in &entry_nbrs {
        if raw == UNUSED_NEIGHBOR || raw >= SUPER_HUB_COUNT {
            continue;
        }
        visit(&mut visited, raw);
        fetch_node(fd, raw, node_buf, checksum)?;
        l1_fetches += 1;
        let d = l2_dist_sq(&query.vec, node_buf);
        if d < best_sd {
            best_sd = d;
            parse_neighbors(node_buf, &mut best_sh_nbrs);
        }
    }

    // Step 2 (L1): evaluate topic-hub neighbors of best super-hub.
    let mut best_th = UNUSED_NEIGHBOR;
    let mut best_td = f32::INFINITY;
    let mut best_e0 = UNUSED_NEIGHBOR;
    for &raw in &best_sh_nbrs {
        if raw == UNUSED_NEIGHBOR || raw < SUPER_HUB_COUNT || raw >= HUB_COUNT {
            continue;
        }
        visit(&mut visited, raw);
        fetch_node(fd, raw, node_buf, checksum)?;
        l1_fetches += 1;
        let d = l2_dist_sq(&query.vec, node_buf);
        if d < best_td {
            best_td = d;
            best_th = raw;
            best_e0 = read_u32_le(node_buf, 272 + 31 * 4);
        }
    }
    if best_th == UNUSED_NEIGHBOR || best_e0 == UNUSED_NEIGHBOR {
        return Err(EIO);
    }

    // Step 3 (L0): beam search seeded with best topic hub + its medoid leaf.
    visit(&mut visited, best_e0);
    fetch_node(fd, best_e0, node_buf, checksum)?;
    l0_fetches += 1;
    let e0_dist = l2_dist_sq(&query.vec, node_buf);
    parse_neighbors(node_buf, &mut raw_nbrs);

    let mut beam = [(f32::INFINITY, UNUSED_NEIGHBOR); EF_SEARCH];
    let mut beam_len = 0usize;
    insert_beam(&mut beam, &mut beam_len, best_td, best_th);
    insert_beam(&mut beam, &mut beam_len, e0_dist, best_e0);

    let mut frontier = [FrontierEntry::EMPTY; MAX_FRONTIER];
    let mut frontier_len = 0usize;
    push_frontier(
        &mut frontier,
        &mut frontier_len,
        FrontierEntry::from_raw(e0_dist, &raw_nbrs),
    );

    while let Some(cur) = pop_frontier_min(&mut frontier, &mut frontier_len) {
        if beam_len >= EF_SEARCH && cur.dist > beam[EF_SEARCH - 1].0 {
            break;
        }
        for i in 0..cur.deg as usize {
            let nb = cur.nbrs[i];
            if !visit(&mut visited, nb) {
                continue;
            }
            fetch_node(fd, nb, node_buf, checksum)?;
            l0_fetches += 1;
            let d = l2_dist_sq(&query.vec, node_buf);
            if beam_len < EF_SEARCH || d < beam[EF_SEARCH - 1].0 {
                insert_beam(&mut beam, &mut beam_len, d, nb);
                parse_neighbors(node_buf, &mut raw_nbrs);
                push_frontier(
                    &mut frontier,
                    &mut frontier_len,
                    FrontierEntry::from_raw(d, &raw_nbrs),
                );
            }
        }
    }

    let mut recall_hits = 0usize;
    for &(_, got_id) in &beam[..TOP_K.min(beam_len)] {
        if query.exact_top5.contains(&got_id) {
            recall_hits += 1;
        }
    }
    Ok(QueryStats {
        fetches: l1_fetches + l0_fetches,
        l1_fetches,
        l0_fetches,
        recall_hits,
        latency_ns: monotonic_ns()?.saturating_sub(start),
    })
}

fn run_one(
    suite_name: &str,
    paths: &Paths<'_>,
    mode: Mode,
    round: usize,
    base_cap: usize,
) -> Result<()> {
    let blocks = mode.blocks(base_cap);
    control(paths.policy, mode.policy())?;
    control(paths.extents, mode.extents())?;
    let mut cache_storage = [0u8; 24];
    let mut cache_text = Text::new(&mut cache_storage);
    writeln!(cache_text, "{blocks}").map_err(|_| E2BIG)?;
    control(paths.capacity, cache_text.bytes())?;

    mount(Some(paths.device), TARGET, Some(c"vfat"), MS_RDONLY)?;

    let mut stats_storage = [0u8; 4096];
    let mut lat_ns = [0u64; 16];
    let mut node_buf = [0u8; NODE_BYTES];
    let file_bytes = (NUM_NODES * NODE_BYTES) as u64;
    let result: Result<_> = (|| {
        let fd = open(paths.file, O_RDONLY, 0)?;
        let inner: Result<_> = (|| {
            let mut stat = Stat::default();
            fstat(fd, &mut stat)?;
            if stat.mode & S_IFMT != S_IFREG || stat.size < file_bytes as i64 {
                return Err(EINVAL);
            }
            let mount_open_ctrl_reads = stat_value(
                fs::read_text(paths.stats, &mut stats_storage)?,
                "ctrl_read_submissions",
            )?;
            control(paths.reset, b"cold\n")?;
            if mode.fadvise() {
                let l0_off = u64::from(HUB_COUNT) * NODE_BYTES as u64;
                fadvise64(fd, l0_off, file_bytes - l0_off, POSIX_FADV_NOREUSE)?;
            } else {
                fadvise64(fd, 0, 0, POSIX_FADV_NORMAL)?;
            }

            let wall_start = monotonic_ns()?;
            let mut checksum = 0xcbf29ce484222325u64;
            let mut total_fetches = 0u64;
            let mut l1_fetches = 0u64;
            let mut l0_fetches = 0u64;
            let mut recall_hits = 0usize;
            for (qi, query) in QUERIES.iter().enumerate() {
                let qs = run_query(fd, query, &mut node_buf, &mut checksum)?;
                total_fetches += qs.fetches;
                l1_fetches += qs.l1_fetches;
                l0_fetches += qs.l0_fetches;
                recall_hits += qs.recall_hits;
                lat_ns[qi] = qs.latency_ns;
            }
            let wall_ns = monotonic_ns()?.saturating_sub(wall_start);
            if recall_hits != EXPECTED_RECALL_HITS || checksum != EXPECTED_CHECKSUM {
                return Err(EIO);
            }
            // Capture live sysfs stats BEFORE unmount so fat_extent_bytes is recorded.
            let stats_len = fs::read_text(paths.stats, &mut stats_storage)?.len();
            Ok((
                mount_open_ctrl_reads,
                wall_ns,
                checksum,
                total_fetches,
                l1_fetches,
                l0_fetches,
                recall_hits,
                stats_len,
            ))
        })();
        let closed = close(fd);
        let measured = inner?;
        closed?;
        Ok(measured)
    })();
    let unmounted = umount(TARGET);
    let (
        mount_open_ctrl_reads,
        wall_ns,
        checksum,
        total_fetches,
        l1_fetches,
        l0_fetches,
        recall_hits,
        stats_len,
    ) = result?;
    unmounted?;

    let stats = core::str::from_utf8(&stats_storage[..stats_len]).map_err(|_| EIO)?;
    let lat = &mut lat_ns[..QUERIES.len()];
    sort_latency(lat);
    let q = |p: usize| lat[(lat.len() - 1) * p / 100];
    let mean = (lat.iter().map(|&ns| u128::from(ns)).sum::<u128>() / lat.len() as u128) as u64;

    let mut output_storage = [0u8; 4096];
    let mut out = Text::new(&mut output_storage);
    write!(
        out,
        concat!(
            "HNSWBENCH_RESULT {{\"suite\":\"{}\",\"mode\":\"{}\",\"round\":{},",
            "\"base_blocks\":{},\"bcache_blocks\":{},\"queries\":{},\"top_k\":{},",
            "\"ef_search\":{},\"recall_hits\":{},\"recall_total\":{},",
            "\"node_fetches\":{},\"l1_fetches\":{},\"l0_fetches\":{},",
            "\"checksum\":\"0x{:016x}\",\"wall_ns\":{},\"min_ns\":{},",
            "\"p50_ns\":{},\"p95_ns\":{},\"max_ns\":{},\"mean_ns\":{},",
            "\"mount_open_ctrl_reads\":{}",
        ),
        suite_name,
        mode.name(),
        round,
        base_cap,
        blocks,
        QUERIES.len(),
        TOP_K,
        EF_SEARCH,
        recall_hits,
        QUERIES.len() * TOP_K,
        total_fetches,
        l1_fetches,
        l0_fetches,
        checksum,
        wall_ns,
        q(0),
        q(50),
        q(95),
        q(100),
        mean,
        mount_open_ctrl_reads,
    )
    .map_err(|_| E2BIG)?;

    for key in [
        "cache_enabled",
        "cache_capacity_blocks",
        "cache_resident_blocks",
        "cache_data_budget_bytes",
        "cache_resident_data_bytes",
        "cache_metadata_bytes",
        "cache_total_bytes",
        "cache_read_requests",
        "cache_read_hits",
        "cache_read_misses",
        "cache_write_requests",
        "cache_write_hits",
        "cache_write_misses",
        "cache_flush_requests",
        "cache_evictions",
        "cache_invalidations",
        "ctrl_present",
        "ctrl_read_submissions",
        "ctrl_write_submissions",
        "ctrl_flush_submissions",
        "ctrl_read_bytes",
        "ctrl_write_bytes",
        "ctrl_failures",
        "ctrl_retries",
        "driver_cache_bytes",
        "driver_readahead_bytes",
        "driver_buffer_bytes",
        "total_software_budget_bytes",
        "cache_policy_id",
        "cache_protected_blocks",
        "cache_ghost_bytes",
        "fat_extents_enabled",
        "fat_extent_bytes",
    ] {
        let value = stat_value(stats, key)?;
        write!(out, ",\"{key}\":{value}").map_err(|_| E2BIG)?;
    }
    writeln!(out, "}}").map_err(|_| E2BIG)?;
    write_all(1, out.bytes())
}

fn run(args: &[&CStr]) -> Result<()> {
    let config = Config::parse(args)?;
    for dir in [c"/dev", c"/proc", c"/mnt", TARGET] {
        match fs::stat_mode(dir) {
            Ok(mode) if mode & S_IFMT == S_IFDIR => {}
            Ok(_) => return Err(EINVAL),
            Err(ENOENT) => {
                mkdir(dir, 0o755)?;
            }
            Err(error) => return Err(error),
        }
    }

    let mut device = [0; 256];
    let mut file = [0; 4096];
    let mut cap_buf = [0; 256];
    let mut pol_buf = [0; 256];
    let mut ext_buf = [0; 256];
    let mut reset_buf = [0; 256];
    let mut stats_buf = [0; 256];
    let dev = config.dev.as_bytes();
    let control_path = |buf, name| fs::path(buf, &[b"/sys/block/", dev, name]);
    let paths = Paths {
        device: fs::path(&mut device, &[b"/dev/", dev])?,
        file: fs::path(&mut file, &[b"/mnt/fatbench/", config.file.as_bytes()])?,
        capacity: control_path(&mut cap_buf, b"/cache_blocks")?,
        policy: control_path(&mut pol_buf, b"/cache_policy")?,
        extents: control_path(&mut ext_buf, b"/fat_extents")?,
        reset: control_path(&mut reset_buf, b"/reset")?,
        stats: control_path(&mut stats_buf, b"/stats")?,
    };

    if matches!(config.suite, Suite::Ablation | Suite::All) {
        for round in 1..=config.rounds {
            let mut order = Mode::ALL;
            if round % 2 == 0 {
                order.reverse();
            }
            for mode in order {
                run_one("ablation", &paths, mode, round, config.b1)?;
            }
        }
    }
    if matches!(config.suite, Suite::Curve | Suite::All) {
        for round in 1..=config.curve_rounds {
            for raw in config.schedule.split(',') {
                let cap = capacity(raw)?;
                let mut order = Mode::ALL;
                if round % 2 == 0 {
                    order.reverse();
                }
                for mode in order {
                    run_one("curve", &paths, mode, round, cap)?;
                }
            }
        }
    }
    write_all(1, b"HNSWBENCH_DONE\n")
}

#[unsafe(no_mangle)]
extern "C" fn user_main(sp: *const usize) -> ! {
    let mut args = [c""; process::MAX_WORDS];
    // SAFETY: _start passes the original Linux entry stack.
    let result = unsafe { process::startup_args(sp, &mut args) }.and_then(|len| run(&args[..len]));
    if let Err(errno) = result {
        print(2, format_args!("hnswbench failed errno={errno}\n"));
        exit_group(1);
    }
    exit_group(0)
}
