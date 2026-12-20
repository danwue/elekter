use super::*;

fn slots(start: DateTime<Utc>, prices: impl IntoIterator<Item = f32>) -> Vec<Slot> {
    prices
        .into_iter()
        .enumerate()
        .map(|(i, price)| Slot {
            start: start + STEP * i as i32,
            price: NotNan::new(price).unwrap(),
            devices: BTreeMap::new(),
        })
        .collect()
}

fn fixture() -> App {
    let mut app = parse_config(
        r#"
        [package]
        day = 10.0
        night = 5.0
        [floor]
        threshold = 20.0
        ratio_min = 0.5
        window = "30m"
        cmd_on = ["sleep", "60"]
        cmd_off = ["true"]
        [water]
        threshold = 100.0
        ratio_max = 0.5
        cmd_on = ["false"]
        cmd_off = ["elekter-no-such-command"]
    "#,
    )
    .unwrap();
    let start: DateTime<Utc> = "2026-01-05T05:00:00Z".parse().unwrap();
    let prices = slots(start, [10., 40., 20., 30.]);
    app.schedule(NonEmpty::from_vec(prices).unwrap());
    app
}

#[test]
fn validate_ratios_and_windows() {
    let base = "[package]\nday=1\nnight=2\n[slots]\ncmd_on=['true']\ncmd_off=['false']\n";
    let parse = |settings: &str| parse_config(&format!("{base}{settings}"));
    assert!(parse("").unwrap().devices.contains_key("slots"));
    let both = "threshold = 100\nratio_min = 0.5\nratio_max = 0.5";
    assert!(parse(both).is_ok());
    assert!(parse(&format!("{both}\nwindow = '30m'")).is_err());
    assert!(parse("threshold = 100\nratio_max = 0.5\nwindow = '1h'").is_ok());
    for settings in [
        "ratio_min = -0.1",
        "threshold = 20\nratio_max = 1.1",
        "threshold = 20\nratio_min = 0.6\nratio_max = 0.4",
        "ratio_max = 0.5",
        "window = '1h'",
    ] {
        assert!(parse(settings).is_err(), "{settings}");
    }
}

#[test]
fn window_ranking_and_rounding() {
    let mut app = fixture();
    let start = app.slots[0].start;
    let mut min = app.devices.remove("floor").unwrap();
    let mut max = app.devices.remove("water").unwrap();
    max.window = min.window;
    // Only the minimum gives priority to slots enabled in an earlier window.
    let falling = slots(start, [30., 25., 21.]);
    let rising = slots(start, [21., 25., 30.]);
    assert_eq!(enabled_slots(&min, &falling), [false, true, false]);
    assert_eq!(enabled_slots(&max, &rising), [true, false, false]);

    min.window = None;
    max.window = None;
    let tied = slots(start, [30.; 3]);
    assert_eq!(enabled_slots(&min, &tied), [true, true, false]);
    assert_eq!(enabled_slots(&max, &tied), [true, false, false]);
    max.ratio_min = min.ratio_min;
    assert_eq!(enabled_slots(&max, &tied), [true, true, false]);
}

#[test]
fn oversized_window_uses_the_whole_short_day() {
    let mut app = fixture();
    // Tallinn switches to summer time on March 29, leaving 92 quarter-hours.
    let start: DateTime<Utc> = "2026-03-29T00:00:00+02:00".parse().unwrap();
    let slots = slots(start, (0..92).map(|i| i as f32));
    // Floor has a 50% minimum, water a 50% maximum.
    for (name, device) in &mut app.devices {
        device.window = Some(Duration::from_secs(24 * 3600));
        let on = enabled_slots(device, &slots);
        assert_eq!(on.into_iter().filter(|&b| b).count(), 46, "{name}");
    }
}

#[test]
fn overrides_layer_over_the_automatic_schedule() {
    let mut app = fixture();
    let current = app.slots[0].start;
    let edit = |a, b, forced| Override {
        device: "floor".into(),
        start: current + STEP * a,
        end: current + STEP * b,
        forced,
    };
    let states = |app: &App, name: &str| {
        app.slots
            .iter()
            .map(|s| s.devices[name].on())
            .collect::<Vec<_>>()
    };
    let automatic = [true, false, true, false];
    assert_eq!(app.slots[0].price, 20.0);
    assert_eq!(states(&app, "floor"), automatic);
    assert!(app.edit(edit(1, 4, Some(true)), current).is_success());
    assert!(app.edit(edit(2, 3, Some(false)), current).is_success());
    assert_eq!(states(&app, "floor"), [true, true, false, true]);
    assert_eq!(states(&app, "water"), automatic);
    assert!(app.edit(edit(1, 4, None), current).is_success());
    assert_eq!(states(&app, "floor"), automatic);
    assert!(
        app.edit(edit(0, 1, Some(true)), current + STEP)
            .is_client_error()
    );
    assert!(app.edit(edit(2, 5, Some(true)), current).is_client_error());
    assert!(app.running.is_empty());
}

#[tokio::test]
async fn slow_and_failed_commands_are_independent() {
    let mut app = fixture();
    let current = app.slots[0].start;
    app.dispatch(current, None);
    let slow = app.running.remove("floor").unwrap();
    let failed = app.running.remove("water").unwrap();
    timeout(Duration::from_secs(2), failed)
        .await
        .unwrap()
        .unwrap();
    assert!(!slow.is_finished());
    app.running.insert("floor".into(), slow);
    let edit = Override {
        device: "floor".into(),
        start: current,
        end: current + STEP,
        forced: Some(false),
    };
    assert_eq!(app.edit(edit, current), StatusCode::NO_CONTENT);
    assert_eq!(app.running.len(), 1);
    app.running.remove("floor").unwrap().await.unwrap();
    app.dispatch(current + STEP, None);
    app.running.remove("water").unwrap().await.unwrap();
}

#[tokio::test]
async fn retry_after_price_failure_and_clear_yesterday() {
    let mut yesterday = fixture();
    yesterday.slots[0].devices.get_mut("floor").unwrap().forced = Some(false);
    let app = Arc::new(Mutex::new(yesterday));
    let midnight: DateTime<Utc> = "2026-01-05T22:00:00Z".parse().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let prices = (0..96)
        .map(|i| {
            let timestamp = (midnight + STEP * i).timestamp();
            format!(r#"{{"timestamp":{timestamp},"price":2}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let data = format!(r#"{{"success":true,"data":{{"ee":[{prices}]}}}}"#);
    let invalid = [
        "not JSON",
        r#"{"success":true,"data":{}}"#,
        r#"{"success":true,"data":{"ee":[{"timestamp":0,"price":"unknown"}]}}"#,
        r#"{"success":true,"data":{"ee":[]}}"#,
        r#"{"success":false,"data":{"ee":[{"timestamp":0,"price":2}]}}"#,
    ];
    let mut routes = Router::new()
        .route("/error", get(async || StatusCode::SERVICE_UNAVAILABLE))
        .route("/", get(async move || data));
    for (i, body) in invalid.into_iter().enumerate() {
        routes = routes.route(&format!("/{i}"), get(async move || body));
    }
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });

    load_day(&app, midnight, &format!("{url}/error")).await;
    assert!(app.lock().unwrap().slots.is_empty());
    let mut current = midnight;
    for (i, body) in invalid.iter().enumerate() {
        current += STEP;
        load_day(&app, current, &format!("{url}/{i}")).await;
        let mut app = app.lock().unwrap();
        app.dispatch(current, None);
        assert!(app.slots.is_empty() && app.running.is_empty(), "{body}");
    }
    load_day(&app, current + STEP, &url).await;
    load_day(&app, current + STEP * 2, &format!("{url}/error")).await;
    let app = app.lock().unwrap();
    assert_eq!(app.slots[0].start, midnight);
    assert_eq!(app.slots[1].price, 7.);
    assert_eq!(app.slots[0].devices["floor"].forced, None);
}
