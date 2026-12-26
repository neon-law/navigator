//! The Golden Gate from the Marin Headlands, painted in brush strokes on the server.
//!
//! Every stroke is one short curve in a broken-colour palette. A fixed seed places them, so a sky always paints the
//! same picture, and strokes of one colour share a path to keep the page small.
//!
//! A visitor sees San Francisco's own light and weather, and may ask for others through the page's address.
use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// The light in San Francisco the picture is painted for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Sky {
    Dawn,
    #[default]
    Day,
    Dusk,
    Night,
}

impl Sky {
    pub const ALL: [Self; 4] = [Self::Dawn, Self::Day, Self::Dusk, Self::Night];

    #[must_use]
    pub const fn at_hour(hour: u32) -> Self {
        match hour {
            5..=8 => Self::Dawn,
            9..=15 => Self::Day,
            16..=19 => Self::Dusk,
            _ => Self::Night,
        }
    }

    /// The light over San Francisco now.
    #[cfg(feature = "server")]
    #[must_use]
    pub fn now() -> Self {
        use chrono::Timelike as _;
        Self::at_hour(
            chrono::Utc::now()
                .with_timezone(&chrono_tz::America::Los_Angeles)
                .hour(),
        )
    }

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Dawn => "dawn",
            Self::Day => "day",
            Self::Dusk => "dusk",
            Self::Night => "night",
        }
    }

    const fn paints(self) -> &'static Paints {
        match self {
            Self::Dawn => &DAWN,
            Self::Day => &DAY,
            Self::Dusk => &DUSK,
            Self::Night => &NIGHT,
        }
    }
}

/// The weather over the bridge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Weather {
    #[default]
    Clear,
    Cloudy,
    Rain,
    Storm,
    Snow,
    Fog,
}

impl Weather {
    pub const ALL: [Self; 6] = [
        Self::Clear,
        Self::Cloudy,
        Self::Rain,
        Self::Storm,
        Self::Snow,
        Self::Fog,
    ];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Cloudy => "cloudy",
            Self::Rain => "rain",
            Self::Storm => "storm",
            Self::Snow => "snow",
            Self::Fog => "fog",
        }
    }

    /// Read a National Weather Service description, such as `Mostly Cloudy` or `Light Rain and Fog/Mist`.
    #[must_use]
    pub fn from_report(report: &str) -> Self {
        let report = report.to_ascii_lowercase();
        let says = |words: &[&str]| words.iter().any(|word| report.contains(word));
        if says(&["thunder", "squall"]) {
            Self::Storm
        } else if says(&["snow", "sleet", "hail", "ice pellets"]) {
            Self::Snow
        } else if says(&["rain", "drizzle", "shower"]) {
            Self::Rain
        } else if says(&["fog", "mist", "haze", "smoke"]) {
            Self::Fog
        } else if says(&["overcast", "mostly cloudy"]) || report == "cloudy" {
            Self::Cloudy
        } else {
            Self::Clear
        }
    }
}

/// What the painting shows, and whether the visitor chose it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    pub sky: Sky,
    pub weather: Weather,
    pub chosen: bool,
}

impl Scene {
    /// San Francisco now, with whatever the address `query` names in its place.
    #[must_use]
    pub fn asked(self, query: &str) -> Self {
        let mut scene = self;
        for (name, value) in query.split('&').filter_map(|pair| pair.split_once('=')) {
            match name {
                "sky" => {
                    if let Some(sky) = Sky::ALL.into_iter().find(|sky| sky.word() == value) {
                        (scene.sky, scene.chosen) = (sky, true);
                    }
                }
                "weather" => {
                    if let Some(weather) = Weather::ALL.into_iter().find(|w| w.word() == value) {
                        (scene.weather, scene.chosen) = (weather, true);
                    }
                }
                _ => {}
            }
        }
        scene
    }

    /// The address of the same view at the next time of day.
    #[must_use]
    pub fn next_sky(self) -> String {
        href(
            Sky::ALL[(self.sky as usize + 1) % Sky::ALL.len()],
            self.weather,
        )
    }

    /// The address of the same view in the next weather.
    #[must_use]
    pub fn next_weather(self) -> String {
        href(
            self.sky,
            Weather::ALL[(self.weather as usize + 1) % Weather::ALL.len()],
        )
    }
}

fn href(sky: Sky, weather: Weather) -> String {
    format!("/?sky={}&weather={}#view", sky.word(), weather.word())
}

type Ramp = &'static [&'static str];

/// Each ramp runs from the top or far edge of its subject to the bottom or near edge.
struct Paints {
    sky: Ramp,
    disc: Ramp,
    disc_at: (f32, f32),
    fog: Ramp,
    city: Ramp,
    windows: Ramp,
    water: Ramp,
    glint: Ramp,
    bridge: Ramp,
    hill: Ramp,
    poppy: Ramp,
    lupine: Ramp,
}

const DAWN: Paints = Paints {
    sky: &[
        "#7f9cc0", "#93a9c9", "#aab4d0", "#c3bcd2", "#dcc3cc", "#efc8bd", "#f6cfae", "#f8dbb4",
    ],
    disc: &["#f4703a", "#f98a4b", "#fbb070"],
    disc_at: (455.0, 400.0),
    fog: &["#e9dfe4", "#dcd6e4", "#f4e2da", "#cfd0e2"],
    city: &["#8f93b8", "#7e86ad", "#a59cb9", "#6f789f"],
    windows: &["#fbdcae"],
    water: &[
        "#e9c4b6", "#c3b7c9", "#9fafca", "#7f9cbe", "#6489af", "#54799f",
    ],
    glint: &["#fb9a5c", "#fcc58d", "#f7b0a0"],
    bridge: &["#b4503f", "#cf6a4c", "#8f4249", "#e58a63"],
    hill: &["#7d9384", "#66826f", "#557564", "#47665d", "#3b5654"],
    poppy: &["#f0833a", "#f5a04e", "#e2662f"],
    lupine: &["#8d86bd", "#a89cce", "#7470ad"],
};

const DAY: Paints = Paints {
    sky: &[
        "#5f97c9", "#74a7d3", "#8bb7da", "#a3c6df", "#bcd4e2", "#d3e0e2", "#e6e8df", "#f1ebdb",
    ],
    disc: &["#fff7d8", "#fdeebb", "#fbe6a6"],
    disc_at: (455.0, 210.0),
    fog: &["#f7f6f0", "#e8eef0", "#dbe6ec", "#fbf3e4"],
    city: &["#8fa6c2", "#7d95b5", "#a9b3c4", "#c9c3c4"],
    windows: &["#f6efe0"],
    water: &[
        "#c6dbdc", "#9fc6cf", "#7bb0c2", "#5c99b3", "#4584a4", "#3a7294",
    ],
    glint: &["#f4f3e2", "#dcecea", "#f7e6bd"],
    bridge: &["#c2452f", "#dc6240", "#983a3a", "#ee8a5c"],
    hill: &["#a9b36f", "#8ca661", "#739556", "#5b824f", "#476c49"],
    poppy: &["#f28a1f", "#f8a935", "#e5631f"],
    lupine: &["#7f7cc0", "#a09bd6", "#665fa8"],
};

const DUSK: Paints = Paints {
    sky: &[
        "#4d5f96", "#6a6da6", "#8d7bb0", "#b487af", "#d793a0", "#eea48a", "#f7b975", "#fad07e",
    ],
    disc: &["#fde08a", "#fbc65e", "#f9a94c"],
    disc_at: (455.0, 455.0),
    fog: &["#e6b9b4", "#cda6bb", "#f3cda9", "#b296b9"],
    city: &["#7f739f", "#6b6594", "#95809f", "#5a5988"],
    windows: &["#fde3a0", "#fbc873"],
    water: &[
        "#f1b58a", "#d59a9c", "#a985a9", "#7f77a6", "#5d669a", "#475686",
    ],
    glint: &["#fcd07a", "#f9a866", "#f4c3a0"],
    bridge: &["#a83a35", "#cf5538", "#763043", "#ee8149"],
    hill: &["#6d7560", "#5a6858", "#4a5b54", "#3e4d4f", "#333f4a"],
    poppy: &["#ee7a35", "#f79a49", "#d4572f"],
    lupine: &["#7b6cab", "#9a86bf", "#5f5796"],
};

const NIGHT: Paints = Paints {
    sky: &[
        "#141f45", "#1a2a56", "#223766", "#2c4676", "#385683", "#48668e", "#5b7797", "#6f879e",
    ],
    disc: &["#fbf3cf", "#f3e5b0", "#e4d8b8"],
    disc_at: (455.0, 170.0),
    fog: &["#7f92ae", "#6b80a2", "#95a3b8", "#5d7296"],
    city: &["#22335c", "#1c2b50", "#2c3e68", "#172445"],
    windows: &["#fbdc8b", "#f7c25f", "#fbeec2"],
    water: &[
        "#5e789a", "#456289", "#345079", "#284169", "#1e3459", "#172a4b",
    ],
    glint: &["#f0e3ae", "#c9d2cf", "#8fa9c4"],
    bridge: &["#8a3c42", "#a94e47", "#5e3047", "#cb6f50"],
    hill: &["#33505a", "#2a454f", "#233b46", "#1c313d", "#172935"],
    poppy: &["#b8663f", "#cf8049", "#99513c"],
    lupine: &["#5c5f97", "#7576ad", "#484c81"],
};

const WIDTH: f32 = 800.0;
const HEIGHT: f32 = 1000.0;
const HORIZON: f32 = 575.0;
const NEAR: Tower = Tower {
    x: 222.0,
    top: 175.0,
    foot: 742.0,
    leg: 30.0,
    width: 15.0,
};
const FAR: Tower = Tower {
    x: 618.0,
    top: 402.0,
    foot: 604.0,
    leg: 11.0,
    width: 6.0,
};

struct Tower {
    x: f32,
    top: f32,
    foot: f32,
    leg: f32,
    width: f32,
}

/// `SplitMix64`: small, seeded, and the same on every host.
struct Hand(u64);

impl Hand {
    #[allow(clippy::cast_precision_loss)]
    fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) >> 48) as f32 / 65_536.0
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.unit()
    }

    /// A colour near `at` (0 to 1) along the ramp, with `spread` of its neighbours mixed in.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn dip(&mut self, ramp: Ramp, at: f32, spread: f32) -> usize {
        let last = (ramp.len() - 1) as f32;
        let wander = (self.unit() + self.unit() - 1.0) * spread;
        (at.mul_add(last, wander)).round().clamp(0.0, last) as usize
    }

    /// Any colour on the ramp.
    fn pick(&mut self, ramp: Ramp) -> usize {
        let at = self.unit();
        self.dip(ramp, at, 0.0)
    }
}

/// One coat of paint: strokes of a single ramp and brush width, one path per colour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coat {
    /// Brush width in tenths of a unit.
    tenths: u16,
    ramp: Ramp,
    paths: Vec<String>,
}

impl Coat {
    fn new(ramp: Ramp, tenths: u16) -> Self {
        Self {
            tenths,
            ramp,
            paths: vec![String::new(); ramp.len()],
        }
    }

    /// A stroke from `(x, y)` running `(dx, dy)`, bowed by `bow` across its length.
    fn stroke(&mut self, colour: usize, (x, y): (f32, f32), (dx, dy): (f32, f32), bow: f32) {
        write!(
            self.paths[colour],
            "M{x:.0} {y:.0}q{:.0} {:.0} {dx:.0} {dy:.0}",
            dx / 2.0,
            dy / 2.0 + bow
        )
        .expect("a String accepts every write");
    }

    /// Dabs laid end to end from one point to another.
    fn line(&mut self, hand: &mut Hand, from: (f32, f32), to: (f32, f32), dab: f32) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = dx.hypot(dy);
        let mut walked = 0.0;
        while walked < length {
            let (at, step) = (walked / length, (dab * 1.35).min(length - walked) / length);
            let colour = hand.pick(self.ramp);
            let shake = hand.between(-0.8, 0.8);
            self.stroke(
                colour,
                (from.0 + dx * at + shake, from.1 + dy * at),
                (dx * step, dy * step),
                shake,
            );
            walked += dab;
        }
    }
}

impl Coat {
    /// The brush width, as an SVG length.
    #[must_use]
    pub fn brush(&self) -> String {
        format!("{}.{}", self.tenths / 10, self.tenths % 10)
    }

    /// `(colour, path data)` for every colour the coat used.
    pub fn strokes(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.ramp
            .iter()
            .copied()
            .zip(self.paths.iter().map(String::as_str))
            .filter(|(_, path)| !path.is_empty())
    }
}

/// The finished picture, back to front. `glints` shimmer, `fog` drifts, and `air` is rain or snow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub ground: &'static str,
    pub coats: Vec<Coat>,
    pub fog: Vec<Coat>,
    pub near: Vec<Coat>,
    pub glints: Vec<Coat>,
    pub air: Vec<Coat>,
}

/// The picture for a sky and its weather, painted once per process.
#[must_use]
pub fn paint(sky: Sky, weather: Weather) -> &'static Picture {
    static PICTURES: [[OnceLock<Picture>; 6]; 4] = [const { [const { OnceLock::new() }; 6] }; 4];
    PICTURES[sky as usize][weather as usize].get_or_init(|| compose(sky.paints(), weather))
}

fn compose(paints: &Paints, weather: Weather) -> Picture {
    let hand = &mut Hand(1_874);
    let mut coats = sky(hand, paints);
    let glints = match weather {
        Weather::Clear | Weather::Fog => vec![glints(hand, paints)],
        Weather::Cloudy | Weather::Rain | Weather::Storm | Weather::Snow => {
            // The sun or moon is the sky's last coat, and cloud hides it.
            coats.pop();
            coats.extend(clouds(hand, paints, weather));
            Vec::new()
        }
    };
    coats.extend(city(hand, paints));
    coats.extend(water(hand, paints));
    coats.extend(bridge(hand, paints));
    let mut near = headland(hand, paints);
    let air = match weather {
        Weather::Clear | Weather::Cloudy | Weather::Fog => Vec::new(),
        Weather::Rain => vec![rain(hand, paints, 420, 20)],
        Weather::Storm => vec![rain(hand, paints, 720, 26)],
        Weather::Snow => {
            near.push(drifts(hand, paints));
            vec![flakes(hand, paints)]
        }
    };
    Picture {
        ground: paints.sky[paints.sky.len() / 2],
        coats,
        fog: fog(hand, paints, weather == Weather::Fog),
        near,
        glints,
        air,
    }
}

/// Banks of cloud, heaped high and flat beneath. A storm paints them in the dark of the skyline and strikes once.
fn clouds(hand: &mut Hand, paints: &Paints, weather: Weather) -> Vec<Coat> {
    let storm = weather == Weather::Storm;
    let (body, belly) = if storm {
        (paints.city, paints.lupine)
    } else {
        (paints.fog, paints.city)
    };
    let mut under = Coat::new(belly, 300);
    let mut over = Coat::new(body, 210);
    let mut touches = Coat::new(body, 90);
    for bank in 0..13_u8 {
        let centre = (
            f32::from(bank * 5 % 13).mul_add(WIDTH / 12.0, hand.between(-30.0, 30.0)),
            f32::from(bank).mul_add(28.0, hand.between(20.0, 60.0)),
        );
        let reach = hand.between(90.0, 170.0);
        for (coat, count, drop) in [
            (&mut under, 7, 24.0),
            (&mut over, 15, 0.0),
            (&mut touches, 26, -6.0),
        ] {
            for _ in 0..count {
                let along = hand.between(-1.0, 1.0);
                let heap = (1.0 - along * along) * hand.unit() * 46.0;
                let at = (
                    along.mul_add(reach, centre.0) - 18.0,
                    centre.1 + drop - heap,
                );
                coat.stroke(
                    hand.pick(coat.ramp),
                    at,
                    (hand.between(20.0, 42.0), 0.0),
                    -7.0,
                );
            }
        }
    }
    let mut coats = vec![under, over, touches];
    if weather != Weather::Cloudy {
        let mut veil = Coat::new(paints.city, 120);
        for _ in 0..620 {
            let at = (hand.between(-40.0, WIDTH), hand.unit() * HORIZON);
            veil.stroke(
                hand.pick(paints.city),
                at,
                (hand.between(30.0, 60.0), -3.0),
                3.0,
            );
        }
        coats.insert(0, veil);
    }
    if storm {
        let mut bolt = Coat::new(paints.windows, 45);
        for (from, to) in [
            ((505.0, 190.0), (470.0, 290.0)),
            ((470.0, 290.0), (512.0, 300.0)),
            ((512.0, 300.0), (462.0, 430.0)),
            ((490.0, 360.0), (540.0, 420.0)),
        ] {
            bolt.line(hand, from, to, 24.0);
        }
        coats.push(bolt);
    }
    coats
}

fn rain(hand: &mut Hand, paints: &Paints, count: u16, brush: u16) -> Coat {
    let mut coat = Coat::new(paints.fog, brush);
    for _ in 0..count {
        let at = (
            hand.between(-10.0, WIDTH + 40.0),
            hand.between(-30.0, HEIGHT),
        );
        let fall = hand.between(18.0, 40.0);
        coat.stroke(hand.pick(paints.fog), at, (fall * -0.28, fall), 0.0);
    }
    coat
}

fn flakes(hand: &mut Hand, paints: &Paints) -> Coat {
    let mut coat = Coat::new(paints.fog, 60);
    for _ in 0..430 {
        let at = (hand.between(0.0, WIDTH), hand.between(0.0, HEIGHT));
        coat.stroke(hand.pick(paints.fog), at, (1.0, 1.0), 0.0);
    }
    coat
}

/// Snow lying among the flowers.
fn drifts(hand: &mut Hand, paints: &Paints) -> Coat {
    let mut coat = Coat::new(paints.fog, 110);
    for _ in 0..260 {
        let x = hand.between(-10.0, WIDTH);
        let y = hand.unit().mul_add(HEIGHT - crest(x), crest(x));
        coat.stroke(
            hand.pick(paints.fog),
            (x, y),
            (hand.between(14.0, 34.0), -3.0),
            -3.0,
        );
    }
    coat
}

/// Long level strokes that bend close around the sun or moon.
fn sky(hand: &mut Hand, paints: &Paints) -> Vec<Coat> {
    let mut wash = Coat::new(paints.sky, 260);
    let mut broken = Coat::new(paints.sky, 95);
    for (coat, count, reach) in [(&mut wash, 260, 75.0), (&mut broken, 1_050, 38.0)] {
        for _ in 0..count {
            let (x, y) = (
                hand.between(-30.0, WIDTH),
                hand.between(-10.0, HORIZON + 10.0),
            );
            let (across, down) = (x - paints.disc_at.0, y - paints.disc_at.1);
            let away = across.hypot(down).max(1.0);
            let curl = (62.0 / away).min(1.0);
            let run = hand.between(0.6, 1.2) * reach;
            let run = (
                run * (1.0 - curl).mul_add(1.0, curl * -down / away),
                run * (curl * across / away + hand.between(-0.12, 0.12)),
            );
            let colour = hand.dip(paints.sky, y / HORIZON, 2.6);
            coat.stroke(colour, (x, y), run, hand.between(-5.0, 5.0));
        }
    }
    let mut disc = Coat::new(paints.disc, 80);
    for _ in 0..70 {
        let (turn, out) = (hand.between(0.0, TAU), hand.unit().sqrt() * 27.0);
        let at = (
            turn.cos().mul_add(out, paints.disc_at.0),
            turn.sin().mul_add(out, paints.disc_at.1),
        );
        disc.stroke(
            hand.pick(paints.disc),
            at,
            (-turn.sin() * 11.0, turn.cos() * 11.0),
            1.0,
        );
    }
    vec![wash, broken, disc]
}

/// `(left, width, height)` of the skyline, from North Beach to the bay; the pyramid is drawn apart.
const BLOCKS: [(f32, f32, f32); 15] = [
    (655.0, 12.0, 35.0),
    (668.0, 13.0, 52.0),
    (682.0, 10.0, 44.0),
    (693.0, 13.0, 75.0),
    (707.0, 11.0, 64.0),
    (719.0, 10.0, 96.0),
    (730.0, 14.0, 148.0),
    (745.0, 10.0, 87.0),
    (756.0, 12.0, 113.0),
    (769.0, 10.0, 78.0),
    (780.0, 12.0, 102.0),
    (793.0, 12.0, 67.0),
    (640.0, 14.0, 16.0),
    (575.0, 20.0, 9.0),
    (548.0, 24.0, 7.0),
];

/// How many dabs cover `area`, which is small and positive.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn dabs(area: f32) -> u32 {
    area as u32
}

fn city(hand: &mut Hand, paints: &Paints) -> Vec<Coat> {
    let mut hills = Coat::new(paints.city, 70);
    for _ in 0..330 {
        let x = hand.between(285.0, WIDTH);
        let rise = 14.0 + 26.0 * ((x - 285.0) / 515.0) + 9.0 * (x / 46.0).sin();
        let y = HORIZON - hand.unit() * rise;
        let run = (hand.between(10.0, 22.0), hand.between(-3.0, 3.0));
        hills.stroke(hand.pick(paints.city), (x, y), run, -2.0);
    }
    let mut blocks = Coat::new(paints.city, 42);
    let mut windows = Coat::new(paints.windows, 18);
    for (left, width, height) in BLOCKS {
        let foot = HORIZON - 14.0;
        for _ in 0..dabs(height * width / 24.0) + 5 {
            let y = foot - hand.unit() * height;
            let at = (left + hand.unit() * (width - 3.0), y);
            blocks.stroke(
                hand.pick(paints.city),
                at,
                (0.0, hand.between(5.0, 10.0)),
                0.0,
            );
        }
        for _ in 0..dabs(height / 6.0) {
            let at = (left + hand.unit() * width, foot - hand.unit() * height);
            windows.stroke(hand.pick(paints.windows), at, (2.0, 0.0), 0.0);
        }
    }
    for step in 0..52_u8 {
        let up = f32::from(step) / 52.0;
        let half = (1.0 - up) * 10.0;
        let at = (712.0 - half, up.mul_add(-172.0, HORIZON - 16.0));
        blocks.stroke(hand.pick(paints.city), at, (half * 2.0, 0.0), 0.0);
    }
    vec![hills, blocks, windows]
}

/// Level dabs that widen as the water comes nearer.
fn water(hand: &mut Hand, paints: &Paints) -> Vec<Coat> {
    let mut wash = Coat::new(paints.water, 300);
    let mut far = Coat::new(paints.water, 45);
    let mut near = Coat::new(paints.water, 85);
    for _ in 0..230 {
        let depth = hand.unit();
        let at = (
            hand.between(-40.0, WIDTH),
            depth.mul_add(HEIGHT - HORIZON, HORIZON + 8.0),
        );
        wash.stroke(hand.dip(paints.water, depth, 1.0), at, (70.0, 0.0), 2.0);
    }
    for _ in 0..1_250 {
        let depth = hand.unit().powf(1.35);
        let y = depth.mul_add(330.0, HORIZON + 1.0);
        let run = hand.between(0.6, 1.3) * depth.mul_add(34.0, 9.0);
        let colour = hand.dip(paints.water, depth, 3.0);
        let coat = if depth < 0.4 { &mut far } else { &mut near };
        let bow = hand.between(-1.0, 1.0) * depth.mul_add(6.0, 1.0);
        coat.stroke(colour, (hand.between(-20.0, WIDTH), y), (run, 0.0), bow);
    }
    // The towers and the city stand in the water as broken level strokes.
    let mut mirrored = Coat::new(paints.bridge, 45);
    for (tower, count, length) in [(&NEAR, 95, 150.0), (&FAR, 40, 75.0)] {
        for _ in 0..count {
            let down = hand.unit();
            let sway = (down * 17.0).sin() * down * 9.0;
            let at = (
                tower.x + hand.between(-1.0, 1.0) * tower.leg + sway - 6.0,
                down.mul_add(length, tower.foot),
            );
            mirrored.stroke(
                hand.pick(paints.bridge),
                at,
                (hand.between(6.0, 15.0), 0.0),
                1.0,
            );
        }
    }
    vec![wash, far, near, mirrored]
}

/// The height of the deck over the strait at `x`.
fn deck(x: f32) -> f32 {
    x.mul_add(0.052, 505.0)
}

/// The main cable at `x`: hung between the towers, and falling away to each shore.
fn cable(x: f32) -> f32 {
    if x < NEAR.x {
        let along = (NEAR.x - x) / 300.0;
        return along.mul_add(330.0 - 90.0 * along, NEAR.top);
    }
    if x > FAR.x {
        let along = (x - FAR.x) / 190.0;
        return along.mul_add(175.0 - 45.0 * along, FAR.top);
    }
    let along = (x - NEAR.x) / (FAR.x - NEAR.x);
    let chord = along.mul_add(FAR.top - NEAR.top, NEAR.top);
    // The near half of the span is closer, so the sag gathers toward the far tower.
    let sag = 4.0 * along * (1.0 - along);
    sag.mul_add(142.0, chord)
}

fn bridge(hand: &mut Hand, paints: &Paints) -> Vec<Coat> {
    let mut hangers = Coat::new(paints.bridge, 12);
    let mut x = -6.0;
    while x < WIDTH {
        let gap = (13.0 - 9.0 * (x / FAR.x).clamp(0.0, 1.0)).max(4.5);
        if cable(x) < deck(x) - 6.0 {
            hangers.line(hand, (x, cable(x)), (x, deck(x)), 34.0);
        }
        x += gap;
    }
    let mut cables = Coat::new(paints.bridge, 38);
    let mut x = -10.0;
    while x < WIDTH {
        cables.line(hand, (x, cable(x)), (x + 12.0, cable(x + 12.0)), 12.0);
        x += 12.0;
    }
    let mut road = Coat::new(paints.bridge, 55);
    for lane in [0.0_f32, 5.0, 10.0] {
        let mut x = -10.0;
        while x < WIDTH {
            let taper = 1.0 - 0.6 * x / WIDTH;
            let y = lane.mul_add(taper, deck(x));
            road.stroke(
                hand.pick(paints.bridge),
                (x, y),
                (20.0, 1.0),
                hand.between(-1.0, 1.0),
            );
            x += 13.0;
        }
    }
    let mut far = Coat::new(paints.bridge, 48);
    tower(hand, &mut far, &FAR);
    let mut near = Coat::new(paints.bridge, 75);
    tower(hand, &mut near, &NEAR);
    vec![hangers, cables, road, far, near]
}

/// Two stepped legs and the portal struts between them.
fn tower(hand: &mut Hand, coat: &mut Coat, tower: &Tower) {
    let tall = tower.foot - tower.top;
    for side in [-1.0_f32, 1.0] {
        let centre = side.mul_add(tower.leg, tower.x);
        for ply in [-0.5, 0.0, 0.5] {
            let x = f32::mul_add(ply, tower.width, centre);
            coat.line(hand, (x, tower.top), (x, tower.foot), tall / 26.0);
        }
        let x = tower.width.mul_add(side * 0.85, centre);
        coat.line(
            hand,
            (x, tall.mul_add(0.42, tower.top)),
            (x, tower.foot),
            tall / 26.0,
        );
    }
    for (down, plies) in [
        (0.02_f32, 3_u8),
        (0.17, 2),
        (0.33, 2),
        (0.49, 2),
        (0.72, 1),
        (0.86, 1),
    ] {
        for ply in 0..plies {
            let y = down.mul_add(tall, tower.top) + f32::from(ply) * tower.width * 0.45;
            coat.line(
                hand,
                (tower.x - tower.leg, y),
                (tower.x + tower.leg, y),
                tower.leg,
            );
        }
    }
}

/// The bank along the far shore, spilling under the deck. In `thick` fog it climbs until only the towers stand clear.
fn fog(hand: &mut Hand, paints: &Paints, thick: bool) -> Vec<Coat> {
    let mut bank = Coat::new(paints.fog, 150);
    let mut wisps = Coat::new(paints.fog, 60);
    if thick {
        let mut deep = Coat::new(paints.fog, 340);
        for _ in 0..330 {
            let x = hand.between(-50.0, WIDTH);
            let rise = 88.0 + 30.0 * (x / 95.0).sin();
            let y = hand.unit().mul_add(rise + 165.0, 555.0 - rise);
            deep.stroke(
                hand.pick(paints.fog),
                (x, y),
                (hand.between(40.0, 85.0), 0.0),
                -9.0,
            );
        }
        for _ in 0..260 {
            let at = (hand.between(-30.0, WIDTH), hand.between(395.0, 760.0));
            wisps.stroke(
                hand.pick(paints.fog),
                at,
                (hand.between(30.0, 70.0), -2.0),
                -7.0,
            );
        }
        return vec![deep, wisps];
    }
    for _ in 0..120 {
        let x = hand.between(300.0, WIDTH);
        let y = HORIZON - 2.0 + hand.between(-13.0, 13.0) + 8.0 * (x / 60.0).sin();
        bank.stroke(
            hand.pick(paints.fog),
            (x, y),
            (hand.between(30.0, 70.0), 0.0),
            -6.0,
        );
    }
    for _ in 0..150 {
        let x = hand.between(-20.0, WIDTH);
        let y = 548.0 + hand.between(-22.0, 34.0) + 12.0 * (x / 85.0).sin();
        wisps.stroke(
            hand.pick(paints.fog),
            (x, y),
            (hand.between(24.0, 60.0), -2.0),
            -7.0,
        );
    }
    vec![bank, wisps]
}

/// The crest of the near hill at `x`.
fn crest(x: f32) -> f32 {
    // `powf` of a negative is not a number, and one bad number ends a path.
    let along = (x / WIDTH).max(0.0);
    842.0 - 148.0 * along.powf(1.7) + 11.0 * (x / 71.0).sin()
}

/// Grass on the Headlands, then poppies and lupine.
fn headland(hand: &mut Hand, paints: &Paints) -> Vec<Coat> {
    let mut turf = Coat::new(paints.hill, 240);
    let mut grass = Coat::new(paints.hill, 55);
    for (coat, count) in [(&mut turf, 420), (&mut grass, 1_300)] {
        let broad = count < 1_000;
        for _ in 0..count {
            let x = hand.between(-20.0, WIDTH + 10.0);
            let depth = hand.unit();
            let top = crest(x) + if broad { 14.0 } else { 0.0 };
            let y = depth.mul_add(HEIGHT + 20.0 - top, top);
            let colour = hand.dip(paints.hill, depth, 3.0);
            let lean = hand.between(-4.0, 12.0);
            let rise = depth.mul_add(-14.0, -9.0);
            let run = if broad { (34.0, -5.0) } else { (lean, rise) };
            coat.stroke(colour, (x, y), run, hand.between(-3.0, 3.0));
        }
    }
    let mut coats = vec![turf, grass];
    for (ramp, count, drift) in [(paints.lupine, 330, 1.9), (paints.poppy, 430, 0.0)] {
        let mut small = Coat::new(ramp, 65);
        let mut large = Coat::new(ramp, 115);
        for _ in 0..count {
            let x = hand.between(-5.0, WIDTH);
            let depth = hand.unit();
            // Flowers grow in drifts, so a dab in a bare patch is skipped.
            let patch = (x / 58.0 + drift).sin() + (depth * 7.0 + x / 130.0 + drift).cos();
            if patch < hand.between(-0.9, 0.9) {
                continue;
            }
            let y = depth.mul_add(HEIGHT - crest(x) - 14.0, crest(x) + 12.0);
            let coat = if depth < 0.5 { &mut small } else { &mut large };
            let run = if drift > 0.0 {
                (1.0, -9.0)
            } else {
                (6.0, -1.0)
            };
            coat.stroke(hand.pick(ramp), (x, y), run, 2.0);
        }
        coats.extend([small, large]);
    }
    coats
}

/// The sun or moon broken across the water.
fn glints(hand: &mut Hand, paints: &Paints) -> Coat {
    let mut coat = Coat::new(paints.glint, 50);
    for _ in 0..190 {
        let depth = hand.unit();
        let spread = depth.mul_add(62.0, 16.0);
        let x = (hand.unit() + hand.unit() - 1.0).mul_add(spread, paints.disc_at.0);
        let run = hand.between(0.5, 1.2) * depth.mul_add(26.0, 9.0);
        let at = (x - run / 2.0, depth.mul_add(225.0, HORIZON + 14.0));
        coat.stroke(hand.pick(paints.glint), at, (run, 0.0), 1.0);
    }
    coat
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sky_paints_whole_paths_within_the_page_budget() {
        for (sky, weather) in Sky::ALL
            .into_iter()
            .flat_map(|sky| Weather::ALL.map(|weather| (sky, weather)))
        {
            let picture = paint(sky, weather);
            let mut size = 0;
            for coat in picture
                .coats
                .iter()
                .chain(&picture.fog)
                .chain(&picture.near)
                .chain(&picture.glints)
                .chain(&picture.air)
            {
                assert!(coat.strokes().next().is_some(), "{sky:?} has an empty coat");
                for (colour, path) in coat.strokes() {
                    assert!(colour.len() == 7 && colour.starts_with('#'), "{colour}");
                    assert!(
                        path.bytes().all(|b| b"Mq- 0123456789".contains(&b)),
                        "{sky:?}: a browser stops drawing at a malformed number"
                    );
                    size += path.len();
                }
            }
            assert!(size < 200_000, "{sky:?} {weather:?} weighs {size} bytes");
        }
    }

    #[test]
    fn the_clock_chooses_the_light() {
        for (hour, sky) in [
            (4, Sky::Night),
            (5, Sky::Dawn),
            (9, Sky::Day),
            (16, Sky::Dusk),
            (20, Sky::Night),
        ] {
            assert_eq!(Sky::at_hour(hour), sky, "{hour}");
        }
    }

    #[test]
    fn an_address_changes_only_what_it_names() {
        let here = Scene {
            sky: Sky::Dusk,
            weather: Weather::Fog,
            chosen: false,
        };
        assert_eq!(here.asked(""), here);
        assert_eq!(here.asked("sky=noon&weather=&utm=x"), here);
        let rain = here.asked("weather=rain");
        assert!(rain.chosen && rain.sky == Sky::Dusk && rain.weather == Weather::Rain);
        let dawn = here.asked("sky=dawn");
        assert!(dawn.chosen && dawn.sky == Sky::Dawn && dawn.weather == here.weather);
        assert_eq!(here.next_sky(), "/?sky=night&weather=fog#view");
        assert_eq!(here.next_weather(), "/?sky=dusk&weather=clear#view");
    }

    #[test]
    fn a_weather_report_names_one_weather() {
        for (report, weather) in [
            ("Clear", Weather::Clear),
            ("Partly Cloudy", Weather::Clear),
            ("Mostly Cloudy", Weather::Cloudy),
            ("Cloudy", Weather::Cloudy),
            ("Light Rain and Fog/Mist", Weather::Rain),
            ("Thunderstorms and Rain", Weather::Storm),
            ("Light Snow", Weather::Snow),
            ("Fog/Mist", Weather::Fog),
            ("", Weather::Clear),
        ] {
            assert_eq!(Weather::from_report(report), weather, "{report}");
        }
    }
}
