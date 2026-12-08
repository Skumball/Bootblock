//! Boots the real Kickstart when it is available. Set AMIGA_KICK (A1200 Kickstart 3.1) to
//! its path; otherwise the test is skipped.
//!
//!   set AMIGA_KICK=D:\...\kick40068.A1200   (PowerShell: $env:AMIGA_KICK="...")
//!   cargo test --release -p machine --test real_roms -- --nocapture

use machine::inspect;
use machine::rom::{decrypt, validate_kickstart};
use machine::Machine;

#[test]
fn kickstart_reaches_insert_disk_screen() {
    let Ok(kp) = std::env::var("AMIGA_KICK") else {
        eprintln!("skipped: AMIGA_KICK not set");
        return;
    };
    let kick = decrypt(&std::fs::read(kp).unwrap(), None).unwrap();
    validate_kickstart(&kick).unwrap();
    let mut m = Machine::new(kick);
    for _ in 0..2500 {
        m.run_frame();
    }
    assert!(m.cpu.reset_log.is_empty(), "Kickstart rebooted (alert?)");
    let eb = inspect::exec_base(&m.bus).expect("ExecBase");
    let regions = inspect::mem_list(&m.bus, eb);
    assert!(regions.iter().any(|r| r.lower >= 0x20_0000 && r.lower < 0xA0_0000), "fast RAM not in the memory list");
    assert!(regions.iter().any(|r| r.attributes & 2 != 0), "no chip memory");
    let libs: Vec<String> = inspect::lib_list(&m.bus, eb).into_iter().map(|l| l.name).collect();
    assert!(libs.iter().any(|n| n == "intuition.library"), "intuition missing: {libs:?}");
    // The insert-disk screen: more than one colour on screen.
    let first = m.framebuffer[0];
    let differing = m.framebuffer.iter().filter(|&&p| p != first).count();
    assert!(differing > 5000, "screen looks empty ({differing} pixels differ)");
}

/// Also needs AMIGA_WHDLOAD (the WHDLoad executable) and AMIGA_GAME (a WHDLoad game
/// drawer). Boots the game and checks that WHDLoad took over and the game draws a screen.
#[test]
fn whdload_game_starts() {
    let vars = ["AMIGA_KICK", "AMIGA_WHDLOAD", "AMIGA_GAME"].map(std::env::var);
    let [Ok(kp), Ok(wp), Ok(gp)] = vars else {
        eprintln!("skipped: AMIGA_KICK / AMIGA_WHDLOAD / AMIGA_GAME not set");
        return;
    };
    let kick = decrypt(&std::fs::read(kp).unwrap(), None).unwrap();
    let game = machine::whdload::game_in_dir(std::path::Path::new(&gp)).expect("no slave in AMIGA_GAME");
    let tree = machine::whdload::boot_tree(&game, &std::fs::read(wp).unwrap(), &machine::kicklib::collect(&kick, &[]), false).unwrap();
    let disk = machine::disk::build_boot_disk("System", &tree).unwrap();
    let mut m = Machine::new(kick);
    m.attach_disk(&disk);
    for _ in 0..2000 {
        m.run_frame();
    }
    assert!(m.cpu.reset_log.is_empty(), "rebooted");
    assert!(m.cpu.vbr >= 0x20_0000, "WHDLoad did not move the VBR into fast RAM (VBR {:08X})", m.cpu.vbr);
    let first = m.framebuffer[0];
    let differing = m.framebuffer.iter().filter(|&&p| p != first).count();
    assert!(differing > 20000, "game screen looks empty ({differing} pixels differ)");
}
