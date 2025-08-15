use std::{
    fs::File,
    io::BufReader,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode};
use ratatui::{
    layout::{Constraint, Direction, Layout},
    style::{Color, Style},
    widgets::{Block, Borders, Gauge, List, ListItem, Paragraph},
};
use rodio::{Decoder, OutputStream, OutputStreamBuilder, Sink, Source};
use walkdir::WalkDir;

#[derive(Clone)]
struct Track {
    path: PathBuf,
    name: String,
    duration: Option<Duration>,
}

struct App {
    tracks: Vec<Track>,
    selected: usize,
    sink: Option<Arc<Mutex<Sink>>>,
    volume: f32,
    position: Arc<Mutex<Duration>>,
    paused: bool,
    stream_handle: Option<OutputStream>, // Keep stream alive
}

impl App {
    fn new(music_dir: &str) -> Self {
        let mut tracks = vec![];
        for entry in WalkDir::new(music_dir).into_iter().filter_map(Result::ok) {
            let path = entry.path().to_path_buf();
            if let Some(ext) = path.extension().and_then(|e| e.to_str())
                && ["mp3", "wav", "flac", "ogg"].contains(&ext)
            {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                tracks.push(Track {
                    path,
                    name,
                    duration: None,
                });
            }
        }

        // Sort tracks alphabetically
        tracks.sort_by_key(|t| t.name.to_lowercase());

        Self {
            tracks,
            selected: 0,
            sink: None,
            volume: 0.5,
            position: Arc::new(Mutex::new(Duration::ZERO)),
            paused: false,
            stream_handle: None,
        }
    }

    fn play(&mut self) -> Result<()> {
        if self.tracks.is_empty() {
            return Ok(());
        }
        self.stop();

        // Open output stream (keep it alive in struct)
        let stream_handle = OutputStreamBuilder::open_default_stream()?;
        self.stream_handle = Some(stream_handle);

        // Create sink connected to mixer
        let sink = Sink::connect_new(self.stream_handle.as_ref().unwrap().mixer());
        sink.set_volume(self.volume);

        let track = &self.tracks[self.selected];
        let file = BufReader::new(File::open(&track.path)?);
        let source = Decoder::new(file)?;
        let source = source.buffered();

        let duration = source.total_duration();
        self.tracks[self.selected].duration = duration;

        // Wrap sink in Arc<Mutex> for sharing
        let sink = Arc::new(Mutex::new(sink));
        let sink_clone = Arc::clone(&sink);
        let pos = Arc::clone(&self.position);

        // Spawn thread to update position every 500ms while playing
        thread::spawn(move || {
            loop {
                {
                    let s = sink_clone.lock().unwrap();
                    if s.empty() {
                        break;
                    }
                    if !s.is_paused() {
                        let mut p = pos.lock().unwrap();
                        *p += Duration::from_millis(500);
                    }
                }
                thread::sleep(Duration::from_millis(500));
            }
        });

        {
            let s = sink.lock().unwrap();
            s.append(source);
            s.play();
        }

        self.sink = Some(sink);
        self.paused = false;
        *self.position.lock().unwrap() = Duration::ZERO;

        Ok(())
    }

    fn stop(&mut self) {
        if let Some(sink) = &self.sink {
            let s = sink.lock().unwrap();
            s.stop();
        }
        self.sink = None;
        *self.position.lock().unwrap() = Duration::ZERO;
        self.paused = false;
    }

    fn toggle_pause(&mut self) {
        if let Some(sink) = &self.sink {
            let s = sink.lock().unwrap();
            if self.paused {
                s.play();
                self.paused = false;
            } else {
                s.pause();
                self.paused = true;
            }
        }
    }

    fn set_volume(&mut self, vol: f32) {
        self.volume = vol.clamp(0.0, 1.0);
        if let Some(sink) = &self.sink {
            let s = sink.lock().unwrap();
            s.set_volume(self.volume);
        }
    }

    fn next_track(&mut self) -> Result<()> {
        if !self.tracks.is_empty() {
            self.selected = (self.selected + 1) % self.tracks.len();
            self.play()?;
        }
        Ok(())
    }

    fn prev_track(&mut self) -> Result<()> {
        if !self.tracks.is_empty() {
            if self.selected == 0 {
                self.selected = self.tracks.len() - 1;
            } else {
                self.selected -= 1;
            }
            self.play()?;
        }
        Ok(())
    }
}

fn main() -> Result<()> {
    let music_dir = dirs::audio_dir().expect("Could not find audio directory");
    let mut app = App::new(music_dir.to_str().unwrap());

    // Setup terminal
    let mut terminal = ratatui::init();

    loop {
        terminal.draw(|f| {
            let area = f.area();

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .margin(1)
                .constraints([
                    Constraint::Percentage(60),
                    Constraint::Percentage(20),
                    Constraint::Percentage(10),
                    Constraint::Percentage(10),
                ])
                .split(area);

            // Track list widget
            let items: Vec<ListItem> = app
                .tracks
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    let prefix = if i == app.selected { "> " } else { "  " };
                    ListItem::new(format!("{prefix}{}", t.name))
                })
                .collect();

            let list =
                List::new(items).block(Block::default().borders(Borders::ALL).title("Tracks"));
            f.render_widget(list, chunks[0]);

            // Playback info (position/duration + paused)
            let position = *app.position.lock().unwrap();
            let duration = app.tracks.get(app.selected).and_then(|t| t.duration);

            let mut playback_text = if let Some(d) = duration {
                format!(
                    "Position: {:02}:{:02} / {:02}:{:02}",
                    position.as_secs() / 60,
                    position.as_secs() % 60,
                    d.as_secs() / 60,
                    d.as_secs() % 60
                )
            } else {
                format!(
                    "Position: {:02}:{:02}",
                    position.as_secs() / 60,
                    position.as_secs() % 60
                )
            };

            if app.paused {
                playback_text.push_str(" [Paused]");
            }

            let playback = Paragraph::new(playback_text)
                .block(Block::default().borders(Borders::ALL).title("Playback"));
            f.render_widget(playback, chunks[1]);

            // Progress bar gauge
            if let Some(d) = duration {
                let ratio = (position.as_secs_f64() / d.as_secs_f64()).min(1.0);
                let gauge = Gauge::default()
                    .block(Block::default().borders(Borders::ALL).title("Progress"))
                    .gauge_style(Style::default().fg(Color::Cyan).bg(Color::Black))
                    .ratio(ratio);
                f.render_widget(gauge, chunks[2]);
            }

            // Volume display
            let volume = Paragraph::new(format!("Volume: {:.0}%", app.volume * 100.0))
                .block(Block::default().borders(Borders::ALL).title("Volume"));
            f.render_widget(volume, chunks[3]);
        })?;

        if event::poll(Duration::from_millis(200))?
            && let Event::Key(key) = event::read()?
        {
            match key.code {
                KeyCode::Char('q') => break,
                KeyCode::Down => {
                    app.selected = (app.selected + 1).min(app.tracks.len().saturating_sub(1));
                }
                KeyCode::Up => {
                    if app.selected > 0 {
                        app.selected -= 1;
                    }
                }
                KeyCode::Char('p') => {
                    app.play()?;
                }
                KeyCode::Char(' ') => {
                    app.toggle_pause();
                }
                KeyCode::Char('+') => app.set_volume(app.volume + 0.1),
                KeyCode::Char('-') => app.set_volume(app.volume - 0.1),
                KeyCode::Char('n') => app.next_track()?,
                KeyCode::Char('b') => app.prev_track()?,
                _ => {}
            }
        }
    }

    ratatui::restore();
    Ok(())
}
