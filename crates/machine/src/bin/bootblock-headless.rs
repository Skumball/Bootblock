//! Developer tool: boot the fixed machine without a window and report what the CPU did.
//!
//! bootblock-headless --kick <kick.rom> [--rom-key <rom.key>]
//!                [--frames N] [--trace N] [--hist] [--stubs]
//!
//! --hist          show the 20 most executed PCs during the last frame
//! --stubs         list accesses to registers that are not emulated yet
//! --until-pc HEX  stop when the CPU is about to execute this address
//! --break-unmapped  stop when the CPU is about to execute from unmapped memory
//! --dump ADDR LEN  hex dump of memory after the run (repeatable)
//! --disasm ADDR N  disassemble N instructions after the run (repeatable)
//! --watch ADDR LEN  log every write to this range, with the writing instruction
//! --screenshot FILE  save the last complete frame as a PNG, cropped to what the window
//!                  shows (the game's display area, as Bootblock's view follows it)
//! --shots A-B[/S]  with --screenshot X.png, also save frames A..B (every S-th) as X_A.png ...
//! --full-frame     screenshots of the whole framebuffer instead (borders and all)
//! --save-state FILE@N  save a snapshot after frame N
//! --load-state FILE@N  start from a snapshot saved after frame N (same other options);
//!                  also a snapshot slot from Bootblock (SlotN.snap), with @0
//! --hd-dir DIR     build a bootable hard disk (DH0) from a host folder
//! --game DIR     boot straight into a WHDLoad game drawer (bundled WHDLoad 20.0)
//! --whdload PATH  the WHDLoad to run games with (the file, or a folder with C/WHDLoad);
//!                  needed for a game, else from AMIGA_WHDLOAD
//! --insert N@F    put floppy disk N (1 = the first) in DF0: at frame F (repeatable)
//! --writeback      after the run, copy files the game changed back into its drawer
//! --type TEXT@N    type TEXT on the Amiga keyboard at frame N (\\n for Return)
//! --key HEX@A-B    hold an Amiga key (raw code, e.g. 60 = left Shift) from frame A to B
//! --whdload-options  open WHDLoad's splash/options window (needs a click on Start)
//! AMIGA_FPS_LOG=1 prints every 50 frames the different pictures shown, where the CPU's
//!   time went (chip bus, idle loops, its own work) and how long the emulation took.
//! AMIGA_AUD_TRACE=1 logs audio register writes (frame, line, PC).
//! AMIGA_WHDLOAD_ARGS="CUSTOM1=1" adds WHDLoad options to the game's own (a slave's
//!   choices, e.g. skipping a long intro, are listed in it as "C1:B:Skip introduction").
//! --save-chip FILE  save chip RAM at the end
//! --wav FILE      save the audio output as a 48 kHz stereo WAV
//! --fire N        hold joystick fire (port 2) for 5 frames from frame N (repeatable)
//! --joy DIRS@A-B  hold joystick directions/fire (u d l r f) from frame A to B
//! --click N       hold the left mouse button for 5 frames from frame N (repeatable)
//! --rclick N      hold the right mouse button for 5 frames from frame N (repeatable)
//! --mouse DX,DY@N  move the mouse by DX,DY counts, spread over frames from N
//! --log-pc ADDR   log registers every time the CPU reaches ADDR (repeatable)
//! --last N        print the last N instructions before stopping (default 100 with a stop option)
//!
//! CPU exceptions (other than interrupts) are always listed.

use std::time::Instant;

use machine::rom::{decrypt, validate_kickstart};
use machine::Machine;

fn main() {
    let mut kick_path = None;
    let mut key_path = None;
    let mut frames: u64 = 50;
    let mut mouse: Vec<(u64, i32, i32)> = Vec::new();
    let mut wav_path: Option<String> = None;
    let mut save_chip: Option<String> = None;
    let mut presses: Vec<(u64, bool)> = Vec::new();
    let mut rclicks: Vec<u64> = Vec::new();
    let mut joys: Vec<(String, u64, u64)> = Vec::new();
    let mut held_keys: Vec<(u8, u64, u64)> = Vec::new();
    let mut whd_options = false;
    let mut audio: Vec<i16> = Vec::new();
    let mut trace: u64 = 0;
    let mut hist = false;
    let mut stubs = false;
    let mut until_pc: Option<u32> = None;
    let mut last: Option<usize> = None;
    let mut break_unmapped = false;
    let mut log_pcs: Vec<u32> = Vec::new();
    let mut dumps: Vec<(u32, u32)> = Vec::new();
    let mut disasms: Vec<(u32, u32)> = Vec::new();
    let mut watch: Option<(u32, u32)> = None;
    let mut screenshot: Option<String> = None;
    let mut full_frame = false;
    let mut shots: Option<(u64, u64, u64)> = None;
    let mut save_state: Option<(String, u64)> = None;
    let mut load_state: Option<(String, u64)> = None;
    let mut hd_dir: Option<String> = None;
    let mut game_dir: Option<String> = None;
    let mut whdload_path: Option<String> = None;
    let mut writeback = false;
    let mut inserts: Vec<(usize, u64)> = Vec::new();
    let mut typing: Vec<(u64, String)> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--kick" => kick_path = args.next(),
            "--rom-key" => key_path = args.next(),
            "--frames" => frames = args.next().and_then(|v| v.parse().ok()).unwrap_or(frames),
            "--trace" => trace = args.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--hist" => hist = true,
            "--until-pc" => {
                until_pc = args.next().and_then(|v| u32::from_str_radix(v.trim_start_matches('$').trim_start_matches("0x"), 16).ok());
                if until_pc.is_none() {
                    eprintln!("--until-pc needs a hex address, e.g. --until-pc F807DA");
                    std::process::exit(2);
                }
            }
            "--last" => last = args.next().and_then(|v| v.parse().ok()),
            "--break-unmapped" => break_unmapped = true,
            "--log-pc" => {
                if let Some(a) = args.next().and_then(|v| u32::from_str_radix(v.trim_start_matches('$'), 16).ok()) {
                    log_pcs.push(a);
                }
            }
            "--disasm" => {
                let a = args.next().and_then(|v| u32::from_str_radix(v.trim_start_matches('$'), 16).ok());
                let n = args.next().and_then(|v| v.parse::<u32>().ok());
                match (a, n) {
                    (Some(a), Some(n)) => disasms.push((a, n.min(2000))),
                    _ => {
                        eprintln!("--disasm needs a hex address and a decimal count");
                        std::process::exit(2);
                    }
                }
            }
            "--watch" => {
                let hex = |v: Option<String>| v.and_then(|v| u32::from_str_radix(v.trim_start_matches('$'), 16).ok());
                match (hex(args.next()), hex(args.next())) {
                    (Some(a), Some(l)) => watch = Some((a, a + l)),
                    _ => {
                        eprintln!("--watch needs a hex address and a hex length");
                        std::process::exit(2);
                    }
                }
            }
            "--screenshot" => screenshot = args.next(),
            "--full-frame" => full_frame = true,
            "--shots" => {
                shots = args.next().and_then(|v| {
                    let (r, step) = v.split_once('/').unwrap_or((&v, "1"));
                    let (a, b) = r.split_once('-')?;
                    Some((a.parse().ok()?, b.parse().ok()?, step.parse::<u64>().ok()?.max(1)))
                })
            }
            "--hd-dir" => hd_dir = args.next(),
            "--game" => game_dir = args.next(),
            "--whdload" => whdload_path = args.next(),
            "--writeback" => writeback = true,
            "--insert" => {
                let v = args.next().unwrap_or_default();
                let (n, f) = v.split_once('@').unwrap_or(("", ""));
                inserts.push((n.parse::<usize>().unwrap_or(1).max(1) - 1, f.parse().unwrap_or(0)));
            }
            "--type" => {
                let v = args.next().unwrap_or_default();
                match v.rsplit_once('@').and_then(|(t, f)| f.parse::<u64>().ok().map(|f| (f, t.replace("\\n", "\n")))) {
                    Some(x) => typing.push(x),
                    None => {
                        eprintln!("--type needs TEXT@FRAME, e.g. --type \"dir\\n@800\"");
                        std::process::exit(2);
                    }
                }
            }
            "--wav" => wav_path = args.next(),
            "--save-chip" => save_chip = args.next(),
            "--save-state" | "--load-state" => {
                let v = args.next().and_then(|v| {
                    let (f, n) = v.rsplit_once('@')?;
                    Some((f.to_string(), n.parse::<u64>().ok()?))
                });
                let Some(v) = v else {
                    eprintln!("{a} needs FILE@FRAME");
                    std::process::exit(2);
                };
                if a == "--save-state" {
                    save_state = Some(v);
                } else {
                    load_state = Some(v);
                }
            }
            "--key" => {
                // e.g. --key 60@2400-2600: hold Amiga key $60 (left Shift) from frame
                // 2400 to 2600. Keys given the same frames are pressed together.
                let v = args.next().unwrap_or_default();
                let parsed = v.split_once('@').and_then(|(c, r)| {
                    let (a, b) = r.split_once('-')?;
                    Some((u8::from_str_radix(c.trim_start_matches('$'), 16).ok()?, a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
                });
                match parsed {
                    Some(k) => held_keys.push(k),
                    None => {
                        eprintln!("--key needs HEXCODE@START-END, e.g. --key 60@2400-2600 (Amiga raw key codes)");
                        std::process::exit(2);
                    }
                }
            }
            "--joy" => {
                // e.g. --joy ur@2400-2600: hold up+right from frame 2400 to 2600.
                let v = args.next().unwrap_or_default();
                let parsed = v.split_once('@').and_then(|(d, r)| {
                    let (a, b) = r.split_once('-')?;
                    Some((d.to_string(), a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))
                });
                match parsed {
                    Some(j) => joys.push(j),
                    None => {
                        eprintln!("--joy needs DIRS@START-END, e.g. --joy ur@2400-2600 (u d l r f)");
                        std::process::exit(2);
                    }
                }
            }
            "--fire" | "--click" => {
                let Some(n) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("{a} needs a frame number");
                    std::process::exit(2);
                };
                presses.push((n, a == "--fire"));
            }
            "--rclick" => {
                let Some(n) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                    eprintln!("--rclick needs a frame number");
                    std::process::exit(2);
                };
                rclicks.push(n);
            }
            "--whdload-options" => whd_options = true,
            "--mouse" => {
                let v = args.next().unwrap_or_default();
                let parsed = v.rsplit_once('@').and_then(|(d, f)| {
                    let (x, y) = d.split_once(',')?;
                    Some((f.parse::<u64>().ok()?, x.parse::<i32>().ok()?, y.parse::<i32>().ok()?))
                });
                match parsed {
                    Some(x) => mouse.push(x),
                    None => {
                        eprintln!("--mouse needs DX,DY@FRAME, e.g. --mouse 200,100@900");
                        std::process::exit(2);
                    }
                }
            }
            "--dump" => {
                let hex = |v: Option<String>| v.and_then(|v| u32::from_str_radix(v.trim_start_matches('$').trim_start_matches("0x"), 16).ok());
                match (hex(args.next()), hex(args.next())) {
                    (Some(a), Some(l)) => dumps.push((a, l.min(0x1000))),
                    _ => {
                        eprintln!("--dump needs a hex address and a hex length, e.g. --dump 0 100");
                        std::process::exit(2);
                    }
                }
            }
            "--stubs" => stubs = true,
            _ => {
                eprintln!("unknown argument {a}");
                std::process::exit(2);
            }
        }
    }
    let Some(kick_path) = kick_path else {
        eprintln!("usage: bootblock-headless --kick <kick.rom> [--rom-key <rom.key>] [--frames N] [--trace N] [--hist] [--stubs]");
        std::process::exit(2);
    };

    let fail = |msg: String| -> ! {
        eprintln!("{msg}");
        std::process::exit(1);
    };
    let raw = std::fs::read(&kick_path).unwrap_or_else(|e| fail(format!("{kick_path}: {e}")));
    let key = key_path.map(|p| std::fs::read(&p).unwrap_or_else(|e| fail(format!("{p}: {e}"))));
    let kick = decrypt(&raw, key.as_deref()).unwrap_or_else(|e| fail(e.to_string()));
    let ver = validate_kickstart(&kick).unwrap_or_else(|e| fail(e.to_string()));
    println!("Kickstart {}.{}", ver.version, ver.revision);

    let kick_copy = kick.clone();
    let mut m = Machine::new(kick);
    let game = game_dir.as_ref().map(|dir| {
        let mut g = machine::whdload::game_in_dir(std::path::Path::new(dir)).unwrap_or_else(|| fail(format!("{dir}: no WHDLoad slave or programs found")));
        if !g.floppies.is_empty() {
            for f in &g.floppies {
                println!("Floppy: {}", f.display());
            }
        } else if g.self_boot {
            // A folder of programs: run the first (the Windows program asks).
            if g.slave_file.is_empty() {
                g.slave_file = g.programs[0].clone();
            }
            println!("Programs: {:?}, running {}", g.programs, g.slave_file);
        }
        println!(
            "Game: {} ({}), slave {} v{}, base memory {} KB, expansion memory {} KB",
            g.title(),
            g.slave.copyright,
            g.slave_file,
            g.slave.version,
            g.slave.base_mem / 1024,
            g.slave.exp_mem / 1024
        );
        g
    });
    // The WHDLoad to run (the first) and any others beside it, for snapshots made with
    // them: from --whdload (a WHDLoad file, or a folder with one in, as the frontend's
    // WHDLoad folder), else AMIGA_WHDLOAD.
    let whdloads: Vec<Vec<u8>> = match game.as_ref() {
        None => Vec::new(),
        Some(g) if !g.floppies.is_empty() => Vec::new(),
        Some(_) => {
            let wp = whdload_path.clone().or_else(|| std::env::var("AMIGA_WHDLOAD").ok()).unwrap_or_else(|| {
                fail("a game needs WHDLoad: --whdload PATH (or AMIGA_WHDLOAD), the WHDLoad file or its folder".into())
            });
            let p = std::path::Path::new(&wp);
            let found = if p.is_file() {
                std::fs::read(p).ok().filter(|d| machine::whdload::whdload_version(d).is_some()).into_iter().collect()
            } else {
                machine::whdload::find_whdload(p)
            };
            if found.is_empty() {
                fail(format!("{wp}: no WHDLoad program found (the WHDLoad file, or the folder with C/WHDLoad)"));
            }
            println!("WHDLoad: {} ({wp})", machine::whdload::whdload_version(&found[0]).unwrap_or_default());
            found
        }
    };
    if let Some(g) = game.as_ref().filter(|g| !g.floppies.is_empty()) {
        let disks = machine::floppies::load(&g.floppies).unwrap_or_else(|e| fail(e));
        for d in &disks {
            println!("Disk: {:?}", d.name);
        }
        m.bus.floppy.load(disks);
    }
    let game_disk = game.as_ref().filter(|g| g.floppies.is_empty()).map(|g| {
        let wh = whdloads.first().cloned().unwrap_or_default();
        println!("Icon options: {:?}", machine::whdload::icon_args(g));
        let dirs: Vec<std::path::PathBuf> = std::path::Path::new(&kick_path).parent().map(|p| p.to_path_buf()).into_iter().collect();
        let kicks = machine::kicklib::collect(&kick_copy, &dirs);
        if !g.slave.kick_names.is_empty() {
            let names: Vec<&str> = kicks.iter().map(|(n, _)| n.as_str()).collect();
            println!("Slave wants Kickstart {:?}; Devs/Kickstarts: {}", g.slave.kick_names.join(" or "), names.join(", "));
            for (n, d) in &kicks {
                if let Some(p) = machine::kicklib::check(n, d) {
                    println!("  warning: {p}");
                }
            }
        }
        let tree = machine::whdload::boot_tree(g, &wh, &kicks, whd_options).unwrap_or_else(|e| fail(e.to_string()));
        let disk = machine::disk::build_boot_disk("System", &tree).unwrap_or_else(|e| fail(e.to_string()));
        println!("Hard disk: {} cylinders ({} MB)", disk.cylinders, disk.image.len() >> 20);
        disk
    });
    let disk = hd_dir.as_ref().map(|dir| {
        let root = storage::Node::from_host_dir("", std::path::Path::new(dir)).unwrap_or_else(|e| fail(format!("{dir}: {e}")));
        let storage::Node::Dir { children, .. } = root else { unreachable!() };
        let disk = machine::disk::build_boot_disk("System", &children).unwrap_or_else(|e| fail(e.to_string()));
        println!("Hard disk: {} cylinders ({} MB) built from {dir}", disk.cylinders, disk.image.len() >> 20);
        disk
    });
    let disk = disk.or(game_disk);
    if let Some(d) = &disk {
        m.attach_disk(d);
        if let Ok(path) = std::env::var("AMIGA_SAVE_HDF") {
            std::fs::write(&path, &d.image).ok();
            println!("disk image saved to {path}");
        }
    }
    if stubs {
        m.bus.stub_log = Some(Default::default());
    }
    m.cpu.exception_log = Some(Vec::new());
    m.bus.watch = watch;
    m.break_pc = until_pc;
    m.break_unmapped = break_unmapped;
    m.log_pcs = log_pcs;
    let last = last.unwrap_or(if until_pc.is_some() || break_unmapped { 100 } else { 0 });
    if last > 0 {
        m.trace_len = last;
        m.trace = Some(Default::default());
    }
    println!("reset: SSP={:08X} PC={:08X}", m.cpu.a[7], m.cpu.pc);

    for _ in 0..trace {
        let pc = m.cpu.pc;
        let op = m.bus.peek32(pc) >> 16;
        m.cpu.step(&mut m.bus);
        println!("{pc:08X}  {op:04X}  SR={:04X} D0={:08X} A7={:08X}", m.cpu.sr(), m.cpu.d[0], m.cpu.a[7]);
    }

    let t0 = Instant::now();
    let mut ran = 0;
    // The window's view of the picture, for screenshots.
    let mut view = machine::view::AutoView::new(machine::SCREEN_W as u32, machine::SCREEN_H as u32);
    // AMIGA_FPS_LOG=1 prints, every second, how many different pictures were shown.
    let mut fps_log = std::env::var_os("AMIGA_FPS_LOG").map(|_| FpsLog { max: std::env::var_os("AMIGA_MAX").is_some(), ..Default::default() });
    // AMIGA_CPU_SPEED=1 (or 1.5, 3...) runs the CPU at that multiple of a 28 MHz 68030
    // instead of the built-in 2x, for comparisons.
    if let Some(x) = std::env::var("AMIGA_CPU_SPEED").ok().and_then(|v| v.parse::<f64>().ok()) {
        m.cpu_speed = (x * 16.0).round().max(1.0) as u32;
    }
    let mut state_hash = std::env::var("AMIGA_STATE_HASH").ok().and_then(|v| v.parse().ok()).map(|every| StateHash { every, hash: 0 });
    // AMIGA_MAX=1: the frontend's Max speed (the CPU speed follows the time taken); its
    // speed is printed with AMIGA_FPS_LOG.
    // AMIGA_MAX=0.5: with half a second a frame, say, for a PC that is never too slow.
    let faster = std::env::var("AMIGA_MAX").ok().map(|v| v.parse::<f64>().ok().filter(|&b| b < 1.0).unwrap_or(machine::MAX_BUDGET));
    // AMIGA_QUICK_BUS=1: Max's quicker way to chip RAM, at a fixed speed (AMIGA_SPEED).
    if faster.is_some() || std::env::var_os("AMIGA_QUICK_BUS").is_some() {
        m.set_quick_bus(true);
    }
    // AMIGA_STOCK=1: stock A1200 timing (as the frontend's Fixed 14 MHz, with AMIGA_SPEED=7).
    if std::env::var_os("AMIGA_STOCK").is_some() {
        m.set_stock(true);
    }
    // AMIGA_A500=1: the frontend's Fixed 7 MHz (stock timing, the CPU's waits on the
    // chip bus three times as long, its own work at CPU_SPEED_A500).
    if std::env::var_os("AMIGA_A500").is_some() {
        m.set_stock(true);
        m.narrow_bus = true;
        m.cpu_speed = machine::CPU_SPEED_A500;
    }
    let mut first = 0;
    if let Some((file, n)) = &load_state {
        let data = std::fs::read(file).unwrap_or_else(|e| fail(format!("{file}: {e}")));
        // A snapshot slot from Bootblock: its state follows a header (see slot_state).
        let data = slot_state(&data).map_or(data.clone(), <[u8]>::to_vec);
        let refs = Machine::snapshot_refs(&data).and_then(machine::snapref::decode).unwrap_or_else(|e| fail(format!("{file}: {e}")));
        let dict = match &game_dir {
            Some(d) => machine::snapref::rebuild(std::path::Path::new(d), &whdloads, &m.bus.kick, &refs, None).unwrap_or_else(|e| fail(format!("{file}: {e}"))),
            None => Vec::new(),
        };
        m.load_state(&data, &dict).unwrap_or_else(|e| fail(format!("{file}: {e}")));
        first = n + 1;
    }
    // AMIGA_SPEED=n: a fixed CPU speed in sixteenths of a 28 MHz 68030 (32 = the usual
    // 56 MHz), for timing and profiling higher speeds.
    if let Some(v) = std::env::var("AMIGA_SPEED").ok().and_then(|v| v.parse().ok()) {
        m.cpu_speed = v;
    }
    for i in first..frames {
        if hist && i + 1 == frames {
            m.pc_hist = Some(Default::default());
        }
        let fire = presses.iter().any(|&(f, j)| j && i >= f && i < f + 5);
        let click = presses.iter().any(|&(f, j)| !j && i >= f && i < f + 5);
        let held = |c: char| joys.iter().any(|(d, a, b)| d.contains(c) && i >= *a && i < *b);
        let rclick = rclicks.iter().any(|&f| i >= f && i < f + 5);
        if !presses.is_empty() || !joys.is_empty() || !rclicks.is_empty() {
            m.joystick(held('u'), held('d'), held('l'), held('r'), fire || held('f'), false);
            m.mouse_buttons(click, rclick);
        }
        // Mouse moves arrive at most 8 counts per frame per axis, like a real mouse.
        for (f, dx, dy) in mouse.iter_mut() {
            if i >= *f && (*dx != 0 || *dy != 0) {
                let sx = (*dx).clamp(-8, 8);
                let sy = (*dy).clamp(-8, 8);
                m.mouse_move(sx, sy);
                *dx -= sx;
                *dy -= sy;
            }
        }
        for (f, t) in &typing {
            if *f == i {
                m.type_text(t);
            }
        }
        for &(code, a, b) in &held_keys {
            if i == a {
                m.key(code, true);
            }
            if i == b {
                m.key(code, false);
            }
        }
        let ft = Instant::now();
        let t = Instant::now();
        if let Some(budget) = faster {
            m.run_frame_max(budget);
        } else {
            m.run_frame();
        }
        let took = t.elapsed().as_secs_f64();
        ran += 1;
        for &(n, f) in &inserts {
            if f == i {
                m.bus.floppy.insert_by_hand(n);
            }
        }
        if let Some((file, n)) = &save_state {
            if i == *n {
                let t = Instant::now();
                let (mut files, dict) = match &game_dir {
                    Some(d) => machine::snapref::build(std::path::Path::new(d), whdloads.first().map_or(&[][..], Vec::as_slice), &m.bus.kick),
                    None => (Vec::new(), Vec::new()),
                };
                let kick = m.bus.kick.clone();
                let data = m.save_state(&dict, |used| {
                    machine::snapref::mark_used(&mut files, &kick, used);
                    machine::snapref::encode(&files)
                });
                if std::env::var_os("AMIGA_SNAP_STATS").is_some() {
                    let c = |d: &[u8]| snap::lz::compress(d, &dict).len() / 1024;
                    let disk = m.bus.gayle.drive.as_ref().map_or(0, |d| c(&d.image));
                    let fb: Vec<u8> = m.framebuffer.iter().flat_map(|p| p.to_le_bytes()).collect();
                    println!("Snapshot parts (KB): chip {} fast {} disk {} picture {}", c(&m.bus.chip), c(&m.bus.z2), disk, c(&fb));
                }
                std::fs::write(file, &data).unwrap_or_else(|e| fail(format!("{file}: {e}")));
                println!("Snapshot: {} bytes in {:.0} ms", data.len(), t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        view.update(m.display_area, m.picture_blank());
        if let (Some((a, b, step)), Some(path)) = (shots, &screenshot) {
            if i >= a && i <= b && (i - a) % step == 0 {
                let png = shot_png(&m, &view, full_frame);
                let _ = std::fs::write(path.replace(".png", &format!("_{i}.png")), png);
            }
        }
        if let Some(log) = fps_log.as_mut() {
            log.frame(&m, ran, took);
        }
        if let Some(h) = state_hash.as_mut() {
            h.frame(&m, i);
        }
        if wav_path.is_some() {
            audio.extend(m.bus.paula.out.drain(..));
        } else {
            m.bus.paula.out.clear();
        }
        if m.hit_break {
            break;
        }
        if ft.elapsed().as_secs_f64() > 3.0 {
            println!(
                "Watchdog: frame {} took {:.1}s of real time; stopping. PC={:08X}",
                i + 1,
                ft.elapsed().as_secs_f64(),
                m.cpu.pc
            );
            break;
        }
    }
    let frames = ran;
    if let Some(p) = &save_chip {
        std::fs::write(p, &m.bus.chip).ok();
        println!("Chip RAM saved to {p}");
    }
    {
        let r = |o: usize| m.bus.custom.regs[o >> 1];
        println!(
            "Display regs: BPLCON0={:04X} BPLCON1={:04X} BPLCON2={:04X} BPLCON3={:04X} BPLCON4={:04X} FMODE={:04X} DDF={:04X}-{:04X} DIW={:04X}-{:04X} DIWHIGH={:04X} MOD={:04X}/{:04X} BPL1PT={:04X}{:04X} COP1LC={:04X}{:04X}",
            r(0x100), r(0x102), r(0x104), r(0x106), r(0x10C), r(0x1FC), r(0x092), r(0x094), r(0x08E), r(0x090), r(0x1E4), r(0x108), r(0x10A), r(0x0E0), r(0x0E2), r(0x080), r(0x082)
        );
    }
    println!("Idle loops skipped: {:.1}% of CPU time", m.idle_skipped as f64 * 100.0 / m.cpu.cycles.max(1) as f64);
    if let Some(a) = m.display_area {
        println!("Display area: x {}..{}, rows {}..{} ({}x{} framebuffer pixels)", a[0], a[2], a[1], a[3], a[2] - a[0], a[3] - a[1]);
    }
    if let Some(path) = &wav_path {
        let peak = audio.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
        match std::fs::write(path, machine::wav::encode(&audio, chipset::paula::SAMPLE_RATE)) {
            Ok(()) => println!("Audio written to {path} ({:.1}s, peak {peak})", audio.len() as f64 / 2.0 / 48000.0),
            Err(e) => eprintln!("Cannot write {path}: {e}"),
        }
    }
    if m.hit_break {
        println!("Stopped at {:08X} during frame {}, line {}", m.cpu.pc, m.frame, m.line);
    }
    let el = t0.elapsed().as_secs_f64();
    let emu_secs = frames as f64 / 49.92;
    println!(
        "{frames} frames, {} instructions, PC={:08X} SR={:04X}{}{}",
        m.cpu.instructions,
        m.cpu.pc,
        m.cpu.sr(),
        if m.cpu.stopped { " STOPPED" } else { "" },
        if m.cpu.halted { " HALTED" } else { "" },
    );
    println!("host time {:.3}s for {:.2}s of Amiga time ({:.0}% of real time)", el, emu_secs, 100.0 * el / emu_secs);
    println!(
        "Autoconfig: {:?}{}",
        m.bus.autoconfig.configured,
        if m.bus.guest_exit { "   guest exit signalled (WHDLoad returned)" } else { "" }
    );
    println!(
        "INTENA={:04X} INTREQ={:04X} DMACON={:04X}  CIA-A ICR mask={:02X} CRA={:02X}  CIA-B ICR mask={:02X} CRA={:02X}",
        m.bus.custom.intc.intena,
        m.bus.custom.intc.intreq,
        m.bus.custom.dmacon,
        m.bus.cia_a.icr_mask,
        m.bus.cia_a.ta.cr,
        m.bus.cia_b.icr_mask,
        m.bus.cia_b.ta.cr,
    );
    println!(
        "VBR={:08X} CACR={:08X} USP={:08X} ISP={:08X} MSP={:08X} TC={:08X}",
        m.cpu.vbr,
        m.cpu.cacr,
        m.cpu.get_usp(),
        m.cpu.get_isp(),
        m.cpu.get_msp(),
        m.cpu.mmu.tc
    );
    println!("D: {}", m.cpu.d.iter().map(|v| format!("{v:08X}")).collect::<Vec<_>>().join(" "));
    println!("A: {}", m.cpu.a.iter().map(|v| format!("{v:08X}")).collect::<Vec<_>>().join(" "));

    if m.cpu.reset_log.is_empty() {
        println!("\nRESET instructions executed: none");
    } else {
        println!("\nRESET instructions executed:");
        for (pc, n) in &m.cpu.reset_log {
            println!("  #{n:<10} at {pc:08X}");
        }
    }

    match machine::inspect::exec_base(&m.bus) {
        None => println!("\nExecBase: not found (AbsExecBase = {:08X})", m.bus.peek32(4)),
        Some(eb) => {
            println!("\nExecBase at {eb:08X}");
            println!("  Memory regions:");
            for r in machine::inspect::mem_list(&m.bus, eb) {
                println!(
                    "    {:08X}  {:<20} {:<22} {:08X}-{:08X}  free {} KB",
                    r.header,
                    r.name,
                    machine::inspect::attr_names(r.attributes),
                    r.lower,
                    r.upper,
                    r.free / 1024
                );
            }
            println!("  Libraries:");
            for l in machine::inspect::lib_list(&m.bus, eb) {
                println!("    {:08X}  {:<28} {}.{}", l.base, l.name, l.version, l.revision);
            }
            for (title, off) in [("Devices", 0x15E), ("Resources", 0x150)] {
                let v = machine::inspect::named_list(&m.bus, eb + off);
                println!("  {title}: {}", v.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", "));
            }
            let (run, ready, wait) = machine::inspect::tasks(&m.bus, eb);
            println!("  Tasks:");
            let show = |state: &str, t: &machine::inspect::Task| {
                println!(
                    "    {state:<8} {:08X}  {:<24} pri {:>4}  waits {:08X}  received {:08X}  sp {:08X}",
                    t.tcb, t.name, t.pri, t.sig_wait, t.sig_recvd, t.sp
                );
            };
            if let Some(t) = &run {
                show("running", t);
            }
            for t in &ready {
                show("ready", t);
            }
            for t in &wait {
                show("waiting", t);
            }
        }
    }
    if !m.bus.floppy.disks.is_empty() {
        println!("Disk-request hooks: {:X?}; disk in: {:?}", m.swap_hooks.pcs, m.bus.floppy.inserted.map(|i| i + 1));
    }
    for (f, text, want) in &m.disk_requests {
        println!("Disk asked for at frame {f}: {:?} -> {}", text, want.map_or("no match".to_string(), |i| format!("disk {}", i + 1)));
    }
    if let (true, Some(g)) = (writeback, &game) {
        match machine::floppies::save(&g.floppies, &m.bus.floppy.disks, |_| Ok(())) {
            Ok(w) => w.iter().for_each(|p| println!("Write-back: {}", p.display())),
            Err(e) => println!("Write-back failed: {e}"),
        }
    }
    if let (true, Some(g), Some(d)) = (writeback, &game, &disk) {
        match m.read_partition(d) {
            Some(Ok((_, root))) => {
                let changed = machine::whdload::changed_files(g, &root);
                if changed.is_empty() {
                    println!("Write-back: no files changed");
                }
                for (rel, data) in changed {
                    let path = g.dir.join(&rel);
                    if let Some(parent) = path.parent() {
                        std::fs::create_dir_all(parent).ok();
                    }
                    match std::fs::write(&path, &data) {
                        Ok(()) => println!("Write-back: {} ({} bytes)", rel.display(), data.len()),
                        Err(e) => println!("Write-back of {} failed: {e}", rel.display()),
                    }
                }
            }
            Some(Err(e)) => println!("Write-back skipped: {e}"),
            None => {}
        }
    }
    if let Some(path) = &screenshot {
        let png = shot_png(&m, &view, full_frame);
        match std::fs::write(path, png) {
            Ok(()) => println!("Screenshot written to {path}"),
            Err(e) => println!("Could not write {path}: {e}"),
        }
    }
    if let Some((a, b)) = watch {
        println!("\nWrites to {a:08X}-{:08X}: {}", b - 1, m.bus.watch_hits.len());
        for (addr, v, pc) in m.bus.watch_hits.iter().take(100) {
            println!("  {addr:08X} <- {v:02X}   by instruction at {pc:08X}");
        }
        for (pc, c0, c1, d, w, h, dmod) in &m.bus.watch_blits {
            println!(
                "  changed by a blit started at {pc:08X}: BLTCON0 {c0:04X} BLTCON1 {c1:04X} D {d:08X} size {w}x{h} DMOD {dmod}"
            );
        }
    }
    for (addr, n) in &disasms {
        println!("\nDisassembly at {addr:08X}:");
        let mut a = *addr;
        for _ in 0..*n {
            let read = |x: u32| (m.bus.peek32(x) >> 16) as u16;
            let (t, len) = m68030::disasm::disassemble(&read, a);
            println!("  {a:08X}  {t}");
            a = a.wrapping_add(len.max(2));
        }
    }
    for (addr, len) in &dumps {
        println!("\nMemory at {addr:08X}:");
        let mut a = *addr;
        while a < addr + len {
            let bytes: Vec<String> = (0..16)
                .map(|i| m.bus.peek8(a + i).map_or("--".to_string(), |b| format!("{b:02X}")))
                .collect();
            println!("  {a:08X}  {}", bytes.join(" "));
            a += 16;
        }
    }

    if !m.pc_log.is_empty() {
        println!("\nLogged calls: {}", m.pc_log.len());
        for (frame, pc, d, a) in &m.pc_log {
            let s1 = machine::inspect::string(&m.bus, d[1]);
            let ret = m.bus.peek32(a[7]);
            println!(
                "  frame {frame:<5} {pc:08X}  D0 {:08X} D1 {:08X} ({s1:?}) D2 {:08X} D3 {:08X} A0 {:08X} A1 {:08X}  ret {ret:08X}",
                d[0], d[1], d[2], d[3], a[0], a[1]
            );
        }
    }

    if let Some(log) = m.cpu.exception_log.take() {
        println!("\nCPU exceptions (interrupts not included): {}", log.len());
        // Grouped by vector and address, in order of first occurrence.
        let mut groups: Vec<(u8, u32, u16, u64, u64, usize)> = Vec::new();
        for e in &log {
            match groups.iter_mut().find(|g| g.0 == e.vector && g.1 == e.pc) {
                Some(g) => {
                    g.4 = e.instruction;
                    g.5 += 1;
                }
                None => groups.push((e.vector, e.pc, e.opcode, e.instruction, e.instruction, 1)),
            }
        }
        for (v, pc, op, first, last, n) in groups.iter().take(60) {
            println!("  vector {v:>3} {:<22} at {pc:08X}  opcode {op:04X}  x{n:<6} instr #{first}..#{last}", vector_name(*v));
        }
        if groups.len() > 60 {
            println!("  ... {} more places", groups.len() - 60);
        }
    }

    if let Some(t) = m.trace.take() {
        println!("\nLast {} instructions (registers before each one):", t.len());
        for e in &t {
            let w = e.words;
            let read = |x: u32| {
                let i = (x.wrapping_sub(e.pc) / 2) as usize;
                if i < 3 { w[i] } else { (m.bus.peek32(x) >> 16) as u16 }
            };
            let (text, _) = m68030::disasm::disassemble(&read, e.pc);
            println!(
                "  {:08X}  {:<40} SR {:04X}  D {}",
                e.pc,
                text,
                e.sr,
                e.d.iter().map(|v| format!("{v:08X}")).collect::<Vec<_>>().join(" ")
            );
            println!(
                "  {:61}A {}",
                "",
                e.a.iter().map(|v| format!("{v:08X}")).collect::<Vec<_>>().join(" ")
            );
        }
    }

    if let Some(h) = m.pc_hist.take() {
        let total: u64 = h.values().sum();
        let mut v: Vec<_> = h.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        println!("\nMost executed PCs in the last frame ({total} instructions):");
        for (pc, n) in v.iter().take(20) {
            let op = m.bus.peek32(*pc) >> 16;
            println!("  {pc:08X}  {op:04X}  {n:>8}  {:5.1}%", 100.0 * *n as f64 / total as f64);
        }
    }
    if let Some(log) = m.bus.stub_log.take() {
        println!("\nAccesses to registers that are still stubs:");
        if log.is_empty() {
            println!("  none");
        }
        let mut v: Vec<_> = log.into_iter().collect();
        v.sort_by(|a, b| b.1.count.cmp(&a.1.count).then(a.0.cmp(&b.0)));
        for ((kind, addr), st) in v.iter().take(60) {
            println!("  {kind} {addr:08X}  {:>8}  last {:02X}  {}", st.count, st.last, reg_name(*addr));
        }
        if v.len() > 60 {
            println!("  ... {} more addresses", v.len() - 60);
        }
        if m.bus.stub_overflow > 0 {
            println!("  ({} further accesses not recorded: log full)", m.bus.stub_overflow);
        }
    }
}

fn vector_name(v: u8) -> &'static str {
    match v {
        2 => "(access fault)",
        3 => "(address error)",
        4 => "(illegal instruction)",
        5 => "(divide by zero)",
        6 => "(CHK/CHK2)",
        7 => "(TRAPcc/TRAPV)",
        8 => "(privilege violation)",
        9 => "(trace)",
        10 => "(line A)",
        11 => "(line F)",
        14 => "(format error)",
        32..=47 => "(TRAP #n)",
        _ => "",
    }
}

fn reg_name(addr: u32) -> &'static str {
    match addr {
        0xDF_F000..=0xDF_F1FF => match addr & 0x1FE {
            0x000 => "BLTDDAT",
            0x024 => "DSKLEN",
            0x026 => "DSKDAT",
            0x028 => "REFPTR",
            0x02A => "VPOSW",
            0x02C => "VHPOSW",
            0x02E => "COPCON",
            0x030 => "SERDAT",
            0x032 => "SERPER",
            0x034 => "POTGO",
            0x036 => "JOYTEST",
            0x078 => "SPRHDAT",
            0x07A => "BPLHDAT",
            0x088 => "COPJMP1",
            0x08A => "COPJMP2",
            0x1E4 => "DIWHIGH",
            0x1FC => "FMODE",
            _ => "custom register",
        },
        0xDA_0000..=0xDA_7FFF => "Gayle IDE port",
        0xDA_8000..=0xDA_FFFF => "Gayle register",
        0xDE_0000..=0xDE_FFFF => "Gayle register",
        0xBF_0000..=0xBF_FFFF => "CIA",
        0x0100_0000.. => "unmapped (above 16 MB)",
        _ => "",
    }
}

/// Pictures shown per second (see AMIGA_FPS_LOG).
/// AMIGA_STATE_HASH=n: every n frames, a hash of the machine as a game sees it (the CPU,
/// its clock, chip and fast RAM) and all the pictures and sound so far, to check that a
/// change meant only to make the emulation faster changes nothing else.
struct StateHash {
    every: u64,
    hash: u64,
}

impl StateHash {
    fn add(&mut self, words: impl Iterator<Item = u64>) {
        for w in words {
            self.hash = (self.hash.rotate_left(5) ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }

    fn frame(&mut self, m: &Machine, i: u64) {
        self.add(m.framebuffer.iter().map(|&p| p as u64));
        self.add(m.bus.paula.out.iter().map(|&p| p as u64));
        if (i + 1) % self.every == 0 {
            for ram in [&m.bus.chip, &m.bus.z2] {
                self.add(ram.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap())));
            }
            self.add(m.cpu.d.iter().chain(&m.cpu.a).map(|&v| v as u64));
            self.add([m.cpu.pc as u64, m.cpu.sr() as u64, m.cpu.cycles, m.cpu.instructions].into_iter());
            println!("state f={} {:016x} pc {:08X} instructions {}", i + 1, self.hash, m.cpu.pc, m.cpu.instructions);
        }
    }
}

#[derive(Default)]
struct FpsLog {
    last_hash: u64,
    pictures: u32,
    last_wait: u64,
    last_cycles: u64,
    last_idle: u64,
    last_instructions: u64,
    max: bool,
    /// Seconds spent emulating since the last line, and the slowest frame's.
    took: f64,
    slowest: f64,
}

impl FpsLog {
    fn frame(&mut self, m: &Machine, ran: u64, took: f64) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        m.framebuffer.hash(&mut h);
        let hash = h.finish();
        if hash != self.last_hash {
            self.pictures += 1;
            self.last_hash = hash;
        }
        self.took += took;
        self.slowest = self.slowest.max(took);
        if ran % 50 == 0 {
            let (w, c) = (m.bus.bus_wait, m.cpu.cycles);
            let share = |n: u64| n as f64 * 100.0 / (c - self.last_cycles).max(1) as f64;
            let (bus, idle) = (share(w - self.last_wait), share(m.idle_skipped - self.last_idle));
            println!(
                "fps f={ran} pictures/s {} chip-bus {bus:.0}% idle {idle:.0}% own {:.0}% speed {:.1}x host ms/frame {:.2} max {:.2} instr/frame {}k",
                self.pictures,
                100.0 - bus - idle,
                if self.max { m.max_speed_now } else { m.cpu_speed } as f64 / 16.0,
                self.took * 20.0,
                self.slowest * 1000.0,
                (m.cpu.instructions - self.last_instructions) / 50_000,
            );
            (self.last_wait, self.last_cycles, self.last_idle, self.last_instructions) = (w, c, m.idle_skipped, m.cpu.instructions);
            (self.pictures, self.took, self.slowest) = (0, 0.0, 0.0);
        }
    }
}

/// A screenshot: the part of the frame the window shows (or all of it with `full`), two
/// framebuffer rows per line.
fn shot_png(m: &machine::Machine, view: &machine::view::AutoView, full: bool) -> Vec<u8> {
    if full {
        return machine::png::encode(&m.framebuffer, machine::SCREEN_W, machine::SCREEN_ROWS, 1);
    }
    let [x0, y0, x1, y1] = view.current.map(|v| v as usize);
    let (w, rows) = (x1 - x0, 2 * (y1 - y0));
    let mut px = Vec::with_capacity(w * rows);
    for r in 2 * y0..2 * y1 {
        px.extend_from_slice(&m.framebuffer[r * machine::SCREEN_W + x0..r * machine::SCREEN_W + x1]);
    }
    machine::png::encode(&px, w, rows, 1)
}

/// The machine state in a snapshot slot file from Bootblock: after its header (the
/// magic, when it was made, and a packed thumbnail). None if `data` isn't one.
fn slot_state(data: &[u8]) -> Option<&[u8]> {
    let rest = data.strip_prefix(b"BBSLOT\x02\x1A")?;
    let when = u16::from_le_bytes(rest.get(..2)?.try_into().ok()?) as usize;
    let rest = rest.get(2 + when + 4..)?;
    let n = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    rest.get(4 + n..)
}
