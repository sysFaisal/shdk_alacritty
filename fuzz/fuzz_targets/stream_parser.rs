#![no_main]

use alacritty_terminal::graphics::{GraphicsStreamItem, GraphicsStreamParser};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let mut parser = GraphicsStreamParser::new();
    let mid = data.len() / 2;
    for chunk in [&data[..mid], &data[mid..]] {
        parser.advance(chunk, |item| match item {
            GraphicsStreamItem::Text(_) => {},
            GraphicsStreamItem::Graphics(g) => {
                let _ = alacritty_terminal::graphics::GraphicsCommand::parse(&g);
            },
            GraphicsStreamItem::Osc9(_) | GraphicsStreamItem::Osc99(_) => {},
        });
    }
});
