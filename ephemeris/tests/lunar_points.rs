//! The true lunar node from checksum-verified JPL sources, against an
//! independent analytic series.

use ephemeris::{true_node, EphemerisManifest, FilesystemStore, TdbSeconds, DATA_DIR_ENV};

/// Meeus, *Astronomical Algorithms* (2nd ed.), ch. 47: the true ascending node
/// as the mean node plus its five largest periodic terms.
fn meeus_true_node_degrees(julian_day_tt: f64) -> f64 {
    let t = (julian_day_tt - 2_451_545.0) / 36_525.0;
    let d = (297.850_192_1 + 445_267.111_403_4 * t).to_radians();
    let m = (357.529_109_2 + 35_999.050_290_9 * t).to_radians();
    let m_moon = (134.963_396_4 + 477_198.867_505_5 * t).to_radians();
    let f = (93.272_095_0 + 483_202.017_523_3 * t).to_radians();
    let mean = 125.044_547_9 - 1_934.136_289_1 * t + 0.002_075_4 * t * t;
    let dpsi = -17.20 / 3600.0 * mean.to_radians().sin();
    (mean - 1.4979 * (2.0 * d - 2.0 * f).sin() - 0.1500 * m.sin() - 0.1226 * (2.0 * d).sin()
        + 0.1176 * (2.0 * f).sin()
        - 0.0801 * (2.0 * m_moon - 2.0 * f).sin()
        + dpsi)
        .rem_euclid(360.0)
}

#[test]
fn the_de440_true_node_agrees_with_the_analytic_true_node_series() {
    if std::env::var_os(DATA_DIR_ENV).is_none() {
        eprintln!("skipping: pinned reference kernels are unavailable");
        return;
    }
    let manifest: EphemerisManifest =
        serde_json::from_str(include_str!("../manifest.json")).unwrap();
    let store = FilesystemStore::from_env().expect("configured reference source directory");
    let loaded = ephemeris::load(&store, &manifest).expect("pinned sources verify");
    // Synthetic instants spread across the validated interval.
    let mut worst = 0.0_f64;
    let mut mean_worst = 0.0_f64;
    for step in 0..400 {
        let days = -36_000.0 + f64::from(step) * 135.7;
        let tdb = TdbSeconds(days * 86_400.0);
        let node = true_node(&loaded.ephemeris, tdb).expect("true node evaluates");
        let julian_day = 2_451_545.0 + tdb.0 / 86_400.0;
        let difference =
            (node.lon_deg - meeus_true_node_degrees(julian_day) + 180.0).rem_euclid(360.0) - 180.0;
        let mean = ephemeris::mean_node(tdb).lon_deg;
        let mean_difference =
            (mean - meeus_true_node_degrees(julian_day) + 180.0).rem_euclid(360.0) - 180.0;
        worst = worst.max(difference.abs());
        mean_worst = mean_worst.max(mean_difference.abs());
    }
    // The five-term series is itself good to about a quarter degree; the mean
    // node departs from it by over 1.5°, so this gate tells true from mean.
    assert!(worst < 0.3, "true node departs from the series by {worst}°");
    assert!(
        mean_worst > 1.5,
        "the series must distinguish the true node from the mean node"
    );
}
