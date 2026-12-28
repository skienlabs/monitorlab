//! macOS figures read directly from the system, where the generic library reports zeros.

use std::collections::HashMap;

/// CPU time (user + system, in nanoseconds) every readable process has used since it started.
pub fn process_cpu_ns() -> HashMap<u32, u64> {
    let mut out = HashMap::new();
    #[allow(deprecated)] // libc points to the mach2 crate; one call does not justify it.
    let (numer, denom) = unsafe {
        let mut tb = libc::mach_timebase_info { numer: 0, denom: 0 };
        if libc::mach_timebase_info(&mut tb) != 0 || tb.denom == 0 {
            return out;
        }
        (tb.numer as u128, tb.denom as u128)
    };
    let pids = unsafe {
        let n = libc::proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 {
            return out;
        }
        // Room for processes started between the two calls.
        let mut v = vec![0i32; n as usize + 64];
        let got = libc::proc_listallpids(v.as_mut_ptr().cast(), (v.len() * std::mem::size_of::<i32>()) as i32);
        v.truncate(got.max(0) as usize);
        v
    };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
    for pid in pids.into_iter().filter(|p| *p > 0) {
        // SAFETY: proc_taskinfo is plain numbers, and the kernel writes at most `size` bytes.
        let mut ti: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, (&mut ti as *mut libc::proc_taskinfo).cast(), size) };
        if got == size {
            // Counted in Mach ticks: 1 ns on Intel, about 41.7 ns on Apple silicon.
            let ticks = ti.pti_total_user as u128 + ti.pti_total_system as u128;
            out.insert(pid as u32, (ticks * numer / denom) as u64);
        }
    }
    out
}

/// Bytes read and written since boot, all physical drives together.
pub fn disk_bytes() -> Option<(u64, u64)> {
    let o = std::process::Command::new("/usr/sbin/ioreg").args(["-r", "-c", "IOBlockStorageDriver", "-d", "1", "-w", "0"]).output().ok()?;
    crate::ioreg::parse(&String::from_utf8_lossy(&o.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_busy_process_shows_its_cpu() {
        let me = std::process::id();
        let (a, t) = (process_cpu_ns(), Instant::now());
        while t.elapsed() < Duration::from_millis(500) {
            std::hint::black_box(0u64.wrapping_add(1));
        }
        let b = process_cpu_ns();
        let share = (b[&me] - a[&me]) as f64 / t.elapsed().as_nanos() as f64;
        assert!(share > 0.5 && share < 20.0, "one busy core shows as {share:.2} cores");
    }

    #[test]
    fn writing_moves_the_disk_counter() {
        use std::io::Write;
        let a = disk_bytes().expect("ioreg lists a drive");
        let p = std::env::temp_dir().join(format!("monitorlab-io-{}", std::process::id()));
        let mut f = std::fs::File::create(&p).unwrap();
        f.write_all(&vec![7u8; 32 << 20]).unwrap();
        f.sync_all().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let b = disk_bytes().unwrap();
        let _ = std::fs::remove_file(&p);
        assert!(b.1 >= a.1 + (16 << 20), "{a:?} → {b:?}");
    }

    #[test]
    fn the_process_list_has_cpu_figures() {
        std::thread::spawn(|| loop {
            std::hint::black_box(0u64.wrapping_add(1));
        });
        let d = crate::system::Collector::detail(None);
        let me = std::process::id() as u64;
        let p = d["top_cpu"].as_array().expect("process list").iter().find(|p| p["pid"] == me).cloned();
        assert!(p.as_ref().is_some_and(|p| p["cpu"].as_f64().unwrap() > 1.0), "{p:?}");
    }
}
