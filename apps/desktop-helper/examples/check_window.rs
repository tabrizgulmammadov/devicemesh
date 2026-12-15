//! Whether this PC can show the helper's consent dialog and indicator: opens a window like the
//! dialog, draws 5 frames and closes it (`devicemesh_desktop::ui::check_window`). Exit code 0 when
//! the frames were drawn. CI runs it on the Windows runner, which has no GPU (docs/TESTING.md).

fn main() -> Result<(), String> {
    let drawn = devicemesh_desktop::ui::check_window(5)?;
    println!("window check: {drawn} frame(s) drawn");
    if drawn < 5 {
        return Err(format!("only {drawn} of 5 frames were drawn"));
    }
    Ok(())
}
