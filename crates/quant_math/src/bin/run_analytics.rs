use std::time::{Duration, Instant};

use ndarray::array;
use quant_book::order_book::LimitOrderBook;
use quant_book::types::{OrderBuilder, Side};
use quant_core::telemetry::init_telemetry;
use quant_math::risk_book::{BookRiskMonitor, RiskThresholds};
use quant_math::types::{ConfidenceAlpha, ConfidenceZ, Weights};
use tracing::{info, warn};

const PRICE_SCALE: f64 = 100_000.0;

fn scaled_price(raw_price: u64) -> f64 {
    (raw_price as f64) / PRICE_SCALE
}

fn run_weight_regime(
    label: &str,
    step_id: u64,
    horizons: &[f64],
    monitor: &BookRiskMonitor,
    weights: &Weights,
    z: ConfidenceZ,
    alpha: ConfidenceAlpha,
) -> Result<(), Box<dyn std::error::Error>> {
    let results = monitor.compute_risk_parallel(weights, z, alpha, horizons)?;
    let weight_slice = weights.as_array().as_slice().unwrap_or(&[]);

    for (h, metrics) in results {
        info!(
            step = step_id,
            regime = label,
            horizon = h,
            weights = ?weight_slice,
            var_p = metrics.variance.value(),
            vol = metrics.volatility.value(),
            var = metrics.var.value(),
            es = metrics.expected_shortfall.value(),
            "Portfolio risk comparison"
        );
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_telemetry()?;

    let n_assets: usize = 2;
    let thresholds = RiskThresholds {
        price_change_pct: 0.01,
        min_trade_volume: 15,
        depth_change_pct: 0.25,
        min_elapsed: Duration::from_millis(200),
    };

    let mut monitor = BookRiskMonitor::new(20, n_assets, thresholds)?;
    let mut book_0 = LimitOrderBook::new();
    let mut book_1 = LimitOrderBook::new();

    let equal_weights = Weights::equal_weights(n_assets)?;
    let custom_weights = Weights::new(array![0.75, 0.25])?;

    let z = ConfidenceZ::new(1.6448536269514722)?;
    let alpha = ConfidenceAlpha::new(0.95)?;
    let horizons = [1.0, 4.0, 10.0];

    let base_time = Instant::now();

    let init_orders_0 = [
        OrderBuilder::new().id(1).side(Side::Sell).price(10_050_000).quantity(25).build()?,
        OrderBuilder::new().id(2).side(Side::Sell).price(10_100_000).quantity(25).build()?,
        OrderBuilder::new().id(3).side(Side::Buy).price(9_950_000).quantity(25).build()?,
        OrderBuilder::new().id(4).side(Side::Buy).price(9_900_000).quantity(25).build()?,
    ];
    for ord in init_orders_0 {
        let _ = book_0.add_order(ord)?;
    }

    let init_orders_1 = [
        OrderBuilder::new().id(11).side(Side::Sell).price(20_100_000).quantity(25).build()?,
        OrderBuilder::new().id(12).side(Side::Sell).price(20_200_000).quantity(25).build()?,
        OrderBuilder::new().id(13).side(Side::Buy).price(19_900_000).quantity(25).build()?,
        OrderBuilder::new().id(14).side(Side::Buy).price(19_800_000).quantity(25).build()?,
    ];
    for ord in init_orders_1 {
        let _ = book_1.add_order(ord)?;
    }

    let seed_pairs: &[(u64, u64)] = &[
        (10_000_000, 20_000_000),
        (10_020_000, 20_050_00),
        (9_990_000, 19_950_000),
        (10_010_000, 20_020_000),
    ];
    for &(raw_p0, raw_p1) in seed_pairs {
        monitor.save_asset_price(0, scaled_price(raw_p0))?;
        monitor.save_asset_price(1, scaled_price(raw_p1))?;
    }

    let steps: &[(u64, u64, usize, Side, u64, u64)] = &[
        (1, 250, 0, Side::Buy, 10_050, 18),
        (2, 300, 1, Side::Buy, 19_920, 2),
        (3, 550, 0, Side::Sell, 9_850, 10),
    ];

    let mut last_prices = [100.1_f64, 200.2_f64];

    for &(order_id, offset_ms, asset_idx, side, raw_price, qty) in steps {
        let now = base_time + Duration::from_millis(offset_ms);
        let order = OrderBuilder::new()
            .id(order_id * 100 + asset_idx as u64)
            .side(side)
            .price(raw_price)
            .quantity(qty)
            .build()?;

        let trades = if asset_idx == 0 {
            book_0.add_order(order)?
        } else {
            book_1.add_order(order)?
        };

        let updated_price = trades
            .last()
            .map(|t| scaled_price(t.price.0))
            .unwrap_or_else(|| scaled_price(raw_price));

        last_prices[asset_idx] = updated_price;
        monitor.save_asset_price(asset_idx, updated_price)?;

        info!(
            step = order_id,
            offset_ms,
            asset_idx,
            current_prices = ?last_prices,
            trades_count = trades.len(),
            "Processed multi-asset order book step"
        );

        let books = [&book_0, &book_1];
        if monitor.should_recalculate(&books, &trades, &last_prices, now)? {
            run_weight_regime(
                "equal_weights",
                order_id,
                &horizons,
                &monitor,
                &equal_weights,
                z,
                alpha,
            )?;
            run_weight_regime(
                "custom_weights",
                order_id,
                &horizons,
                &monitor,
                &custom_weights,
                z,
                alpha,
            )?;
        } else {
            warn!(step = order_id, "No recalculation triggered for step");
        }
    }

    Ok(())
}