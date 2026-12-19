//! `rocky debug ...`: diagnostics that measure instead of guessing.

use std::{
    hash::{Hash, Hasher},
    time::{Duration, Instant},
};

use alacritty_terminal::{
    event::VoidListener,
    term::{Config, Term, test::TermSize},
    vte::ansi::{Processor, StdSyncHandler},
};
use anyhow::{Result, bail};

use crate::{
    config::RockyConfig,
    renderer::{
        damage,
        draw::Canvas,
        pane::{PaneStyle, render_pane},
    },
    terminal::{panes::PaneRect, screen},
};

pub fn run(args: &[String]) -> Result<()> {
    if args.first().map(String::as_str) == Some("render-bench") {
        let mut options = BenchOptions {
            frames: 300,
            font: None,
            ligatures: false,
            background: None,
        };
        let mut rest = args[1..].iter();
        while let Some(argument) = rest.next() {
            match argument.as_str() {
                "--ligatures" => options.ligatures = true,
                "--background" => {
                    options.background = Some(
                        rest.next()
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("--background needs an image"))?,
                    )
                }
                "--font" => {
                    options.font = Some(
                        rest.next()
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("--font needs a value"))?,
                    )
                }
                frames => {
                    options.frames = frames
                        .parse::<usize>()
                        .map_err(|_| anyhow::anyhow!("unknown option {frames:?}"))?
                        .clamp(10, 100_000)
                }
            }
        }
        return render_bench(1920, 1080, &options);
    }
    println!(
        "Usage: rocky debug render-bench [FRAMES] [--font FONT] [--ligatures] [--background IMAGE]\n\
         Renders a full 1920x1080 screen of coloured text off-screen with the\n\
         default settings (or the given font, with ligature shaping, or over a\n\
         background image) and reports how long full and partial redraws take,\n\
         and with an image how long composing it for a new window size takes.\n\
         Your configuration file is neither read nor written."
    );
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        Ok(())
    } else {
        bail!("unknown debug command")
    }
}

struct BenchOptions {
    frames: usize,
    font: Option<String>,
    ligatures: bool,
    background: Option<String>,
}

fn render_bench(width: u32, height: u32, options: &BenchOptions) -> Result<()> {
    let frames = options.frames;
    let mut config = RockyConfig::default();
    if let Some(font) = &options.font {
        config.font = font.clone();
    }
    config.typography.ligatures = options.ligatures;
    config.background.image = options.background.clone();
    let image = std::cell::RefCell::new(crate::renderer::background::BackgroundRenderer::new(
        &config.background,
    )?);
    let has_image = image.borrow().has_image();
    let foreground = config.foreground();
    let renderer = crate::app::load_text_renderer(&config, config.font_size, 1.0, None)?;
    let (cell_width, cell_height) = renderer.cell_size();
    let columns = (width / cell_width.max(1)) as usize;
    let lines = (height / cell_height.max(1)) as usize;
    let mut term = Term::new(
        Config::default(),
        &TermSize::new(columns, lines),
        VoidListener,
    );
    let mut parser = Processor::<StdSyncHandler>::new();
    let samples = [
        "\x1b[32mfn\x1b[0m \x1b[1;34mmain\x1b[0m() { \x1b[38;2;255;128;0mlet\x1b[0m x = 42; }",
        "\x1b[7mreverse\x1b[0m \x1b[4munderline\x1b[0m \x1b[3mitalic\x1b[0m ┌──┬──┐ │▒▓█│ ⣿⣿",
        "漢字かなカナ 한국어 émoji-free ünïcödé \x1b[41;97m alert \x1b[0m",
        // Only with --font: operators that fonts turn into ligatures, and
        // emoji sequences (kept out of the default text so results stay
        // comparable with earlier versions).
        "if a != b && c >= d { x => y; } // a -> b === c <= d 👩\u{200D}💻 👍\u{1F3FD} \u{1F1EA}\u{1F1F8} ❤\u{FE0F} नमस्ते हिन्दी שלום مرحبا بالعالم",
    ];
    let samples = &samples[..if options.font.is_some() { 4 } else { 3 }];
    let line_text = |line: usize| {
        let mut text = String::new();
        while text.chars().count() < columns * 2 {
            text.push_str(samples[line % samples.len()]);
            text.push(' ');
        }
        text
    };
    for line in 0..lines {
        parser.advance(&mut term, line_text(line).as_bytes());
        parser.advance(&mut term, b"\x1b[0m\r\n");
    }

    let rect = PaneRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let background = config.background();
    let style = |phase: bool| PaneStyle {
        focused: true,
        window_focused: true,
        cursor_phase_visible: phase,
        background_has_image: has_image,
        hovered_link: None,
        dim: 0.0,
        bell: 0.0,
    };
    // The snapshot as the window takes it, bidi layout included.
    let take_snapshot = |term: &Term<VoidListener>| {
        let mut snapshot = screen::snapshot(term);
        if config.typography.bidi {
            crate::terminal::bidi::reorder(&mut snapshot);
        }
        snapshot
    };
    let full_draw = |term: &Term<VoidListener>, buffer: &mut Vec<u32>, phase: bool| {
        let snapshot = take_snapshot(term);
        image.borrow_mut().render(
            buffer,
            width,
            height,
            background,
            foreground,
            &config.background,
        );
        let mut canvas = Canvas::new(buffer, width, height);
        render_pane(
            &mut canvas,
            rect,
            &snapshot,
            None,
            &renderer,
            &config,
            &style(phase),
            None,
        );
    };
    // The partial path exactly as the window uses it: snapshot, row hashes,
    // plan, restore the dirty bands' background and redraw those rows.
    let partial_draw = |term: &Term<VoidListener>,
                        buffer: &mut Vec<u32>,
                        cache: &mut Option<damage::PaneCache>,
                        phase: bool|
     -> u64 {
        let snapshot = take_snapshot(term);
        let cursor_key = {
            let mut state = damage::hasher();
            (phase, snapshot.cursor.column, snapshot.cursor.shape).hash(&mut state);
            state.finish()
        };
        let current = damage::PaneCache {
            rect,
            key: 0,
            rows: damage::row_hashes(&snapshot, Some(cursor_key)),
        };
        let plan = damage::plan(cache.as_ref(), &current, false, false);
        *cache = Some(current);
        let rows = match plan {
            damage::Plan::Nothing => return 0,
            damage::Plan::Full => {
                image.borrow_mut().render(
                    buffer,
                    width,
                    height,
                    background,
                    foreground,
                    &config.background,
                );
                None
            }
            damage::Plan::Rows(rows) => Some(rows),
        };
        let mut damaged = u64::from(width) * u64::from(height);
        if let Some(rows) = &rows {
            damaged = 0;
            for (x, y, w, h) in damage::row_bands(rect, cell_height, rows) {
                image
                    .borrow()
                    .render_region(buffer, width, height, background, (x, y, w, h));
                damaged += u64::from(w) * u64::from(h);
            }
        }
        let mut canvas = Canvas::new(buffer, width, height);
        render_pane(
            &mut canvas,
            rect,
            &snapshot,
            None,
            &renderer,
            &config,
            &style(phase),
            rows.as_deref(),
        );
        damaged
    };

    let mut buffer = vec![0u32; (width * height) as usize];
    let mut reference = vec![0u32; (width * height) as usize];
    let mut presented = vec![0u32; (width * height) as usize];
    // Warm the glyph cache (and wait for asynchronous font fallback).
    for _ in 0..3 {
        full_draw(&term, &mut buffer, true);
        std::thread::sleep(Duration::from_millis(200));
    }
    println!(
        "Rocky render benchmark: {width}x{height} px, {columns}x{lines} cells, font {:?} {}px, ligatures {}, {frames} frames per scenario",
        renderer.font_path(),
        config.font_size,
        if config.typography.ligatures {
            "on"
        } else {
            "off"
        }
    );
    println!(
        "Times include the snapshot, drawing and copying the frame (whole or damaged part) to the window buffer."
    );
    if let Some(path) = &options.background {
        println!(
            "Background image {path} ({}, opacity {}, readable text {}).",
            config.background.fit, config.background.opacity, config.background.readable_text
        );
        // A window resize composes the image again for the new size.
        let mut resize_times = Vec::new();
        let mut scratch = Vec::new();
        let mut drag_times = Vec::new();
        for step in 0..(frames / 10).max(10) {
            let (w, h) = (
                width - (step as u32 % 7) * 37,
                height - (step as u32 % 5) * 23,
            );
            scratch.resize((w * h) as usize, 0);
            // Apart in time: each size is composed at full quality.
            std::thread::sleep(Duration::from_millis(300));
            let start = Instant::now();
            image.borrow_mut().render(
                &mut scratch,
                w,
                h,
                background,
                foreground,
                &config.background,
            );
            resize_times.push(start.elapsed());
        }
        // Dragging the window edge: sizes change every frame.
        for step in 0..(frames / 5).max(10) {
            let (w, h) = (
                width - (step as u32 % 9) * 11,
                height - (step as u32 % 4) * 7,
            );
            scratch.resize((w * h) as usize, 0);
            let start = Instant::now();
            image.borrow_mut().render(
                &mut scratch,
                w,
                h,
                background,
                foreground,
                &config.background,
            );
            drag_times.push(start.elapsed());
        }
        let refine = image.borrow().refine_deadline().is_some();
        std::thread::sleep(Duration::from_millis(300));
        scratch.resize(((width - 11) * (height - 7)) as usize, 0);
        let start = Instant::now();
        image.borrow_mut().render(
            &mut scratch,
            width - 11,
            height - 7,
            background,
            foreground,
            &config.background,
        );
        let refined = start.elapsed();
        println!("background image after a resize:");
        report("single", &mut resize_times);
        report("dragging", &mut drag_times);
        println!(
            "  {:<9} {:.3} ms (full quality once the resize stops: {})",
            "refine",
            refined.as_secs_f64() * 1000.0,
            if refine { "scheduled" } else { "NOT scheduled" }
        );
    }

    type Step<'a> =
        Box<dyn FnMut(&mut Term<VoidListener>, &mut Processor<StdSyncHandler>, usize) -> bool + 'a>;
    let scenarios: Vec<(&str, Step)> = vec![
        (
            "typing (one character per frame)",
            Box::new(|term, parser, frame| {
                if frame % 60 == 0 {
                    parser.advance(term, b"\r\x1b[2K$ ");
                }
                parser.advance(term, b"x");
                true
            }),
        ),
        ("cursor blink only", Box::new(|_, _, frame| frame % 2 == 0)),
        (
            "scrolling output (one line per frame)",
            Box::new(|term, parser, frame| {
                parser.advance(term, line_text(frame).as_bytes());
                parser.advance(term, b"\x1b[0m\r\n");
                true
            }),
        ),
    ];
    let mut all_identical = true;
    for (name, mut step) in scenarios {
        let mut scenario_term = Term::new(
            Config::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        for line in 0..lines {
            parser.advance(&mut scenario_term, line_text(line).as_bytes());
            parser.advance(&mut scenario_term, b"\x1b[0m\r\n");
        }
        // Full redraw path.
        let mut full_times = Vec::with_capacity(frames);
        let mut term_full = Term::new(
            Config::default(),
            &TermSize::new(columns, lines),
            VoidListener,
        );
        for line in 0..lines {
            parser.advance(&mut term_full, line_text(line).as_bytes());
            parser.advance(&mut term_full, b"\x1b[0m\r\n");
        }
        for frame in 0..frames {
            let phase = step(&mut term_full, &mut parser, frame);
            let start = Instant::now();
            full_draw(&term_full, &mut buffer, phase);
            presented.copy_from_slice(&buffer);
            full_times.push(start.elapsed());
        }
        // Partial redraw path.
        let mut partial_times = Vec::with_capacity(frames);
        let mut cache = None;
        let mut damaged_total = 0u64;
        partial_draw(&scenario_term, &mut buffer, &mut cache, true);
        for frame in 0..frames {
            let phase = step(&mut scenario_term, &mut parser, frame);
            let start = Instant::now();
            let damaged = partial_draw(&scenario_term, &mut buffer, &mut cache, phase);
            // Copy only the damaged pixels, as the window does (approximated
            // by a contiguous copy of the same size).
            presented[..damaged as usize].copy_from_slice(&buffer[..damaged as usize]);
            partial_times.push(start.elapsed());
            damaged_total += damaged;
            if frame % 25 == 0 || frame + 1 == frames {
                full_draw(&scenario_term, &mut reference, phase);
                if reference != buffer {
                    all_identical = false;
                    let differing = reference
                        .iter()
                        .zip(&buffer)
                        .filter(|(a, b)| a != b)
                        .count();
                    println!("  MISMATCH in {name} at frame {frame}: {differing} pixel(s) differ");
                }
            }
        }
        println!("{name}:");
        report("full", &mut full_times);
        report("partial", &mut partial_times);
        println!(
            "  {:<9} {:.1}% of the window redrawn per frame on average",
            "damage",
            damaged_total as f64 * 100.0 / (frames as f64 * f64::from(width) * f64::from(height))
        );
    }
    println!(
        "Partial frames identical to full redraws (checked every 25 frames): {}",
        if all_identical { "yes" } else { "NO" }
    );
    if !all_identical {
        bail!("partial rendering differs from full rendering");
    }
    Ok(())
}

fn report(name: &str, times: &mut [Duration]) {
    times.sort();
    let count = times.len().max(1);
    let mean = times.iter().sum::<Duration>() / count as u32;
    let percentile = |p: f64| times[((count as f64 * p) as usize).min(count - 1)];
    println!(
        "  {name:<9} mean {:>7.3} ms   median {:>7.3} ms   p95 {:>7.3} ms   max {:>7.3} ms",
        ms(mean),
        ms(percentile(0.5)),
        ms(percentile(0.95)),
        ms(times[count - 1]),
    );
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}
