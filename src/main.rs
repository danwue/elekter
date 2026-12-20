use std::{
    collections::BTreeMap,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, Datelike, Days, DurationRound, NaiveTime, TimeDelta, Timelike, Utc};
use chrono_tz::{Europe::Tallinn, Tz};
use nonempty::NonEmpty;
use ordered_float::NotNan;
use serde::{Deserialize, Serialize};
use tokio::{
    net::TcpListener,
    process::Command,
    task::JoinHandle,
    time::{sleep, timeout},
};

type Error = Box<dyn std::error::Error>;

const PRICES_URL: &str = "https://dashboard.elering.ee/api/nps/price";
const STEP: TimeDelta = TimeDelta::minutes(15);
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
struct App {
    package: Package,
    #[serde(flatten)]
    devices: BTreeMap<String, Device>,
    #[serde(skip)]
    slots: Vec<Slot>,
    #[serde(skip)]
    running: BTreeMap<String, JoinHandle<()>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Device {
    threshold: Option<NotNan<f32>>,
    ratio_min: Option<f32>,
    ratio_max: Option<f32>,
    #[serde(default, with = "humantime_serde::option")]
    window: Option<Duration>,
    cmd_on: NonEmpty<String>,
    cmd_off: NonEmpty<String>,
}

#[derive(Deserialize)]
struct Package {
    day: NotNan<f32>,
    night: NotNan<f32>,
}

fn parse_config(text: &str) -> Result<App, Error> {
    let app: App = toml::from_str(text)?;
    for (name, device) in &app.devices {
        let min = device.ratio_min.unwrap_or(0.0);
        let max = device.ratio_max.unwrap_or(1.0);
        if !(0.0 <= min && min <= max && max <= 1.0) {
            return Err(format!("{name}: expected 0 <= ratio_min <= ratio_max <= 1").into());
        }
        if device.window.is_some() && device.ratio_min.is_some() == device.ratio_max.is_some() {
            return Err(
                format!("{name}: window requires exactly one of ratio_min or ratio_max").into(),
            );
        }
        if device.ratio_max.is_some() && device.threshold.is_none() {
            return Err(format!("{name}: ratio_max requires threshold").into());
        }
    }
    Ok(app)
}

#[derive(Deserialize)]
struct PriceResponse {
    success: bool,
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    ee: NonEmpty<Slot>,
}

async fn fetch_prices(url: &str, start: DateTime<Tz>) -> Result<NonEmpty<Slot>, Error> {
    let end = start + Days::new(1) - TimeDelta::seconds(1);
    let params = [("start", start.to_rfc3339()), ("end", end.to_rfc3339())];
    let prices: PriceResponse = reqwest::Client::builder()
        .build()?
        .get(url)
        .query(&params)
        .timeout(TIMEOUT)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if !prices.success {
        return Err("Elering returned success=false".into());
    }
    Ok(prices.data.ee)
}

#[derive(Serialize)]
struct Output {
    automatic: bool,
    forced: Option<bool>,
}

impl Output {
    fn on(&self) -> bool {
        self.forced.unwrap_or(self.automatic)
    }
}

#[derive(Deserialize, Serialize)]
struct Slot {
    // Elering sends Unix seconds. The web interface uses an ISO timestamp.
    #[serde(rename(deserialize = "timestamp"))]
    #[serde(deserialize_with = "chrono::serde::ts_seconds::deserialize")]
    start: DateTime<Utc>,
    price: NotNan<f32>,
    #[serde(skip_deserializing)]
    devices: BTreeMap<String, Output>,
}

fn enabled_slots(device: &Device, slots: &[Slot]) -> Vec<bool> {
    let mut on: Vec<_> = slots
        .iter()
        .map(|s| device.threshold.is_some_and(|limit| s.price <= limit))
        .collect();
    let size = device
        .window
        .map(|w| (w.as_secs() / STEP.num_seconds() as u64) as usize)
        .unwrap_or(slots.len())
        .clamp(1, slots.len());
    let min = (device.ratio_min.unwrap_or(0.0) * size as f32).ceil() as usize;
    let max = (device.ratio_max.unwrap_or(1.0) * size as f32).floor() as usize;
    if min == 0 && max == size {
        return on;
    }
    for start in 0..=slots.len() - size {
        let mut order: Vec<_> = (start..start + size).collect();
        // Minimums reuse enabled slots across windows. Maximums rank by price alone.
        order.sort_by_key(|&i| (min > 0 && !on[i], slots[i].price));
        for (rank, i) in order.into_iter().enumerate() {
            on[i] = rank < min || (on[i] && rank < max);
        }
    }
    on
}

fn run_command(name: String, cmd: &NonEmpty<String>) -> JoinHandle<()> {
    let (program, args) = cmd.split_first();
    let mut command = Command::new(program);
    command
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    tokio::spawn(async move {
        match timeout(TIMEOUT, command.status()).await {
            Ok(Ok(status)) if status.success() => (),
            Ok(Ok(status)) => eprintln!("{name}: {status}"),
            Ok(Err(err)) => eprintln!("{name}: {err}"),
            Err(_) => eprintln!("{name}: command timed out"),
        }
    })
}

type Shared = Arc<Mutex<App>>;

#[derive(Deserialize)]
struct Override {
    device: String,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    forced: Option<bool>,
}

impl App {
    fn schedule(&mut self, prices: NonEmpty<Slot>) {
        self.slots = prices.into();
        let Package { day, night } = self.package;
        for slot in &mut self.slots {
            let time = slot.start.with_timezone(&Tallinn);
            let daytime = (7..22).contains(&time.hour()) && time.weekday().number_from_monday() < 6;
            slot.price += if daytime { day } else { night };
        }
        for (name, device) in &self.devices {
            let enabled = enabled_slots(device, &self.slots);
            for (slot, automatic) in self.slots.iter_mut().zip(enabled) {
                let output = Output {
                    automatic,
                    forced: None,
                };
                slot.devices.insert(name.clone(), output);
            }
        }
    }

    fn dispatch(&mut self, current: DateTime<Utc>, only: Option<&str>) {
        let Some(slot) = self.slots.iter().find(|s| s.start == current) else {
            return;
        };
        for (name, output) in &slot.devices {
            if only.is_some_and(|device| device != name) {
                continue;
            }
            let device = &self.devices[name];
            let on = output.on();
            let cmd = if on { &device.cmd_on } else { &device.cmd_off };
            // A new override supersedes any command still in flight for this device.
            let task = run_command(name.clone(), cmd);
            if let Some(previous) = self.running.insert(name.clone(), task) {
                previous.abort();
            }
        }
    }

    fn edit(&mut self, edit: Override, current: DateTime<Utc>) -> StatusCode {
        let start = self.slots.iter().position(|s| s.start == edit.start);
        let last = self.slots.iter().position(|s| s.start + STEP == edit.end);
        let (Some(start), Some(last)) = (start, last) else {
            return StatusCode::BAD_REQUEST;
        };
        if edit.start < current || start > last || !self.devices.contains_key(&edit.device) {
            return StatusCode::BAD_REQUEST;
        }
        for slot in &mut self.slots[start..=last] {
            slot.devices.get_mut(&edit.device).unwrap().forced = edit.forced;
        }
        if edit.start == current {
            self.dispatch(current, Some(&edit.device));
        }
        StatusCode::NO_CONTENT
    }
}

fn current_slot() -> DateTime<Utc> {
    Utc::now().duration_trunc(STEP).unwrap()
}

async fn get_schedule(State(app): State<Shared>) -> Response {
    let app = app.lock().unwrap();
    let current = current_slot();
    let first = app.slots.partition_point(|s| s.start < current);
    Json(&app.slots[first..]).into_response()
}

async fn set_override(State(app): State<Shared>, Json(edit): Json<Override>) -> StatusCode {
    app.lock().unwrap().edit(edit, current_slot())
}

async fn load_day(app: &Shared, current: DateTime<Utc>, url: &str) {
    let local = current.with_timezone(&Tallinn);
    let day = local.with_time(NaiveTime::MIN).unwrap();
    {
        let mut app = app.lock().unwrap();
        if app.slots.first().is_some_and(|s| s.start == day) {
            return;
        }
        app.slots.clear();
    }
    match fetch_prices(url, day).await {
        Ok(prices) => app.lock().unwrap().schedule(prices),
        Err(err) => eprintln!("Could not fetch prices: {err}. Retrying next quarter-hour."),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 1 || args[0].as_encoded_bytes().starts_with(b"-") {
        return Err("Usage: elekter <config.toml>".into());
    }
    let app = parse_config(&std::fs::read_to_string(&args[0])?)?;
    let app = Arc::new(Mutex::new(app));

    let listener = TcpListener::bind("127.0.0.1:8080").await?;
    let routes = Router::new()
        .route("/", get(async || Html(include_str!("index.html"))))
        .route("/api/schedule", get(get_schedule))
        .route("/api/overrides", post(set_override))
        .with_state(app.clone());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });

    loop {
        load_day(&app, current_slot(), PRICES_URL).await;
        let current = current_slot();
        app.lock().unwrap().dispatch(current, None);
        let wait = (current + STEP - Utc::now()).to_std().unwrap_or_default();
        sleep(wait).await;
    }
}

#[cfg(test)]
mod tests;
