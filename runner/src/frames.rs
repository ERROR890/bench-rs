// SPDX-License-Identifier: GPL-3.0-only
//! PresentMon's CSV and the statistics of CONTRACT.md. The game is selected
//! by its process id: without administrator rights PresentMon can list a
//! process as `<unknown>`, so its name says nothing.

/// A capture that covers less of the route than this is no measurement.
pub const MIN_COVERED: f64 = 0.9;

/// One presented frame of the game.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub swap_chain: String,
    /// `PresentRuntime`: `DXGI`, or `Other` for Vulkan.
    pub runtime: String,
    /// `CPUStartQPC`: when the frame began, by the performance counter.
    pub start: i64,
    /// `MsBetweenPresents`.
    pub ms: f64,
    /// `MsGPUBusy`, if it was measured.
    pub gpu_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
    pub rows: Vec<Row>,
    /// Rows of other processes. There should be none.
    pub others: usize,
    /// Rows of the game without a start or a frame time (`NA`).
    pub without_time: usize,
}

/// Reads the rows of process `pid`.
pub fn read(csv: &str, pid: u32) -> Result<Rows, String> {
    let csv = csv.strip_prefix('\u{feff}').unwrap_or(csv);
    // A hard end can cut the last line short: only whole lines count.
    let whole = &csv[..csv.rfind('\n').map_or(0, |i| i + 1)];
    let mut lines = whole.lines();
    let head: Vec<&str> = lines.next().ok_or("the capture is empty")?.split(',').collect();
    let column = |name: &str| {
        let at = head.iter().position(|h| h.trim() == name);
        at.ok_or_else(|| format!("the capture has no column {name}"))
    };
    let process = column("ProcessID")?;
    let (chain, runtime) = (column("SwapChainAddress")?, column("PresentRuntime")?);
    let (start, ms, gpu) =
        (column("CPUStartQPC")?, column("MsBetweenPresents")?, column("MsGPUBusy")?);
    let mut found = Rows::default();
    for (n, line) in lines.enumerate() {
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        let damaged = || format!("line {} of the capture is damaged", n + 2);
        if cells.len() != head.len() {
            return Err(damaged());
        }
        if cells[process].parse::<u32>().map_err(|_| damaged())? != pid {
            found.others += 1;
            continue;
        }
        let number = |at: usize| match cells[at] {
            "NA" => Ok(None),
            text => match text.parse::<f64>() {
                Ok(v) if v.is_finite() && v >= 0.0 => Ok(Some(v)),
                _ => Err(damaged()),
            },
        };
        // Read as a whole number: the counter has more digits than an `f64`
        // can be trusted with.
        let began = match cells[start] {
            "NA" => None,
            text => Some(text.parse::<i64>().map_err(|_| damaged())?),
        };
        match (began, number(ms)?, number(gpu)?) {
            (Some(start), Some(ms), gpu_ms) => found.rows.push(Row {
                swap_chain: cells[chain].into(),
                runtime: cells[runtime].into(),
                start,
                ms,
                gpu_ms,
            }),
            _ => found.without_time += 1,
        }
    }
    Ok(found)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stats {
    pub runtime: String,
    pub frames: usize,
    /// The sum of the frame times.
    pub seconds: f64,
    pub fps: f64,
    pub low_1pct_fps: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    pub gpu_busy_mean_ms: Option<f64>,
    pub gpu_busy_p95_ms: Option<f64>,
}

/// The statistics of the frames that began from `from` to `to`, on the swap
/// chain that has the most of them.
pub fn stats(rows: &[Row], from: i64, to: i64) -> Result<Stats, String> {
    stats_ranges(rows, &[(from, to)])
}

/// The statistics of all frames that began inside any `(from, to)` range, on
/// the swap chain that has the most of them. Used to pool all zones of a track.
pub fn stats_ranges(rows: &[Row], ranges: &[(i64, i64)]) -> Result<Stats, String> {
    let inside: Vec<&Row> = rows
        .iter()
        .filter(|r| ranges.iter().any(|&(from, to)| (from..=to).contains(&r.start)))
        .collect();
    let mut chains: Vec<(&str, usize)> = vec![];
    for r in &inside {
        match chains.iter_mut().find(|c| c.0 == r.swap_chain) {
            Some(c) => c.1 += 1,
            None => chains.push((&r.swap_chain, 1)),
        }
    }
    let Some((chain, _)) = chains.into_iter().max_by_key(|c| c.1) else {
        return Err(format!(
            "the capture has no frame of the route ({} frames of the game at other times)",
            rows.len()
        ));
    };
    let frames: Vec<&Row> = inside.into_iter().filter(|r| r.swap_chain == chain).collect();
    let mut ms: Vec<f64> = frames.iter().map(|r| r.ms).collect();
    let mut gpu: Vec<f64> = frames.iter().filter_map(|r| r.gpu_ms).collect();
    ms.sort_by(f64::total_cmp);
    gpu.sort_by(f64::total_cmp);
    let (n, sum) = (ms.len(), ms.iter().sum::<f64>());
    if sum <= 0.0 {
        return Err("the frame times of the capture are all 0".into());
    }
    let slowest = &ms[n - (n / 100).max(1)..];
    Ok(Stats {
        runtime: frames[0].runtime.clone(),
        frames: n,
        seconds: sum / 1000.0,
        fps: n as f64 * 1000.0 / sum,
        low_1pct_fps: 1000.0 * slowest.len() as f64 / slowest.iter().sum::<f64>(),
        p50_ms: rank(&ms, 50),
        p95_ms: rank(&ms, 95),
        p99_ms: rank(&ms, 99),
        max_ms: ms[n - 1],
        gpu_busy_mean_ms: (!gpu.is_empty()).then(|| gpu.iter().sum::<f64>() / gpu.len() as f64),
        gpu_busy_p95_ms: (!gpu.is_empty()).then(|| rank(&gpu, 95)),
    })
}

/// Nearest rank: the smallest value that `percent` of all are not above.
fn rank(sorted: &[f64], percent: usize) -> f64 {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "Application,ProcessID,SwapChainAddress,PresentRuntime,\
                        MsBetweenPresents,CPUStartQPC,MsGPUBusy";

    fn row(start: i64, ms: f64) -> Row {
        let (swap_chain, runtime) = ("0xA".to_string(), "Other".to_string());
        Row { swap_chain, runtime, start, ms, gpu_ms: Some(ms / 2.0) }
    }

    #[test]
    fn rows_are_found_by_the_process_id_and_not_by_the_name() {
        let csv = format!(
            "\u{feff}{HEAD}\r\n\
             <unknown>,42,0xA,Other,16.50000000000000,6116775381852,3.5\r\n\
             game.exe,43,0xA,Other,1.0,6116775381853,1.0\r\n\
             game.exe,42,0xB,DXGI,17.0,6116775381854,NA\r\n\
             game.exe,42,0xB,DXGI,NA,6116775381855,1.0\r\n\
             game.exe,42,0xB,DX"
        );
        let r = read(&csv, 42).unwrap();
        assert_eq!((r.rows.len(), r.others, r.without_time), (2, 1, 1));
        let first = &r.rows[0];
        assert_eq!((first.start, first.ms, first.gpu_ms), (6_116_775_381_852, 16.5, Some(3.5)));
        assert_eq!((r.rows[1].swap_chain.as_str(), r.rows[1].gpu_ms), ("0xB", None));
    }

    #[test]
    fn damaged_captures_are_refused() {
        assert!(read("", 1).unwrap_err().contains("empty"));
        let e = read(&(HEAD.replace("MsGPUBusy", "GPUBusy") + "\n"), 1).unwrap_err();
        assert!(e.contains("no column MsGPUBusy"));
        for bad in ["a,1,0xA,Other,16,5", "a,x,0xA,Other,16,5,1", "a,1,0xA,Other,-3,5,1"] {
            assert!(read(&format!("{HEAD}\n{bad}\n"), 1).unwrap_err().contains("line 2"), "{bad}");
        }
        assert_eq!(read(&format!("{HEAD}\n"), 1), Ok(Rows::default()));
    }

    #[test]
    fn the_statistics_are_those_of_the_contract() {
        // 200 frames: 1 ms, 2 ms ... 200 ms, in no order.
        let rows: Vec<Row> = (0..200).map(|i| row(i, ((i * 77) % 200 + 1) as f64)).collect();
        let s = stats(&rows, 0, 199).unwrap();
        assert_eq!((s.frames, s.seconds, s.max_ms), (200, 20.1, 200.0));
        assert!((s.fps - 200.0 / 20.1).abs() < 1e-9);
        // The slowest two of 200 are 199 ms and 200 ms.
        assert!((s.low_1pct_fps - 1000.0 / 199.5).abs() < 1e-9);
        assert_eq!((s.p50_ms, s.p95_ms, s.p99_ms), (100.0, 190.0, 198.0));
        assert_eq!((s.gpu_busy_mean_ms, s.gpu_busy_p95_ms), (Some(50.25), Some(95.0)));
        // Of fewer than 200 frames only the slowest one counts.
        let s = stats(&rows[..3], 0, 199).unwrap();
        assert_eq!(s.low_1pct_fps, 1000.0 / s.max_ms);
        assert_eq!(rank(&[5.0], 1), 5.0);
        assert_eq!(rank(&[1.0, 2.0, 3.0], 50), 2.0);
    }

    #[test]
    fn only_the_route_and_the_busiest_swap_chain_count() {
        let mut rows: Vec<Row> = (0..100).map(|i| row(i * 10, 10.0)).collect();
        // Frames of 50 ms from another swap chain; most of them are not
        // within the route.
        rows.extend((0..200).map(|i| Row { swap_chain: "0xB".into(), ..row(i + 500, 50.0) }));
        let s = stats(&rows, 100, 520).unwrap();
        assert_eq!((s.frames, s.p50_ms, s.seconds), (43, 10.0, 0.43));
        let e = stats(&rows, 5000, 6000).unwrap_err();
        assert!(e.contains("no frame of the route (300 frames"), "{e}");
        assert!(stats(&[row(5, 0.0)], 0, 9).unwrap_err().contains("all 0"));
    }

    #[test]
    fn what_was_not_measured_is_none() {
        let rows = [Row { gpu_ms: None, ..row(1, 10.0) }];
        let s = stats(&rows, 0, 9).unwrap();
        assert_eq!((s.gpu_busy_mean_ms, s.gpu_busy_p95_ms), (None, None));
    }

    #[test]
    fn ranges_pool_frames_rather_than_averaging_means() {
        // Zone 1: 10 frames at 10 ms (100 fps). Zone 2: 30 frames at 20 ms (50 fps).
        // Pooled: 40 frames in 700 ms -> 40000/700 = 57.1428... fps (NOT mean of 100 and 50 = 75).
        let mut rows: Vec<Row> = (0..10).map(|i| row(100 + i, 10.0)).collect();
        // Gap frames between zones must be ignored.
        rows.extend((0..50).map(|i| row(200 + i, 100.0)));
        rows.extend((0..30).map(|i| row(500 + i, 20.0)));
        let s = stats_ranges(&rows, &[(100, 109), (500, 529)]).unwrap();
        assert_eq!(s.frames, 40);
        assert!((s.seconds - 0.7).abs() < 1e-9);
        assert!((s.fps - 40_000.0 / 700.0).abs() < 1e-9);
    }
}
