#![no_main]

use alacritty_terminal::graphics::{GraphicsCommand, GraphicsState};
use alacritty_terminal::index::Point;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some(cmd) = GraphicsCommand::parse(data) else {
        return;
    };
    let mut state = GraphicsState::new();
    let _ = state.process_command(cmd, Point::default(), 10.0, 20.0);
});
