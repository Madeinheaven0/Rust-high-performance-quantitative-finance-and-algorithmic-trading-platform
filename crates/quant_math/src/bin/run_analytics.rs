use std::time::{Duration, Instant};

use ndarray::array;
use quant_math::risk_book::{BookRiskMonitor, RiskThresholds};
use quant_math::types::{ConfidenceAlpha, ConfidenceZ, Weights};
use quant_book::order_book::LimitOrderBook;
use quant_book::types::{OrderBuilder, Price, Side};
use quant_core::telemetry::init_telemetry;
use tracing::{info, warn};

const PRICE_SCALE: f64 = 100.0;

fn scaled_price(raw_price: u64) -> f64 {
    (raw_price as f64) / PRICE_SCALE
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    init_telemetry()?;

    let thresholds = RiskThresholds {
        price_change_pct: 0.01,          // 1.0% relative price move
        min_trade_volume: 15,            // 15 units executed
        depth_change_pct: 0.25,          // 25% total book depth change
        min_elapsed: Duration::from_millis(200),
    };

    let mut monitor = BookRiskMonitor::new(20, thresholds)?;
    let mut book = LimitOrderBook::new();
    let weights = Weights::new(array![1.0])?;
    let z = ConfidenceZ::new(1.6448536269514722)?;
    let alpha = ConfidenceAlpha::new(0.95)?;
    let horizons = [1.0, 4.0, 10.0];

    let base_time = Instant::now();

    // Seed initial passive liquidity (prices in scaled ticks: 10_000 => 100.0)
    let init_orders = [
        OrderBuilder::new().id(1).side(Side::Sell).price(10_050).quantity(25).build()?,
        OrderBuilder::new().id(2).side(Side::Sell).price(10_100).quantity(25).build()?,
        OrderBuilder::new().id(3).side(Side::Buy).price(9_950).quantity(25).build()?,
        OrderBuilder::new().id(4).side(Side::Buy).price(9_900).quantity(25).build()?,
    ];
    for ord in init_orders {
        let _ = book.add_order(ord)?;
    }

    // Seed baseline price history on the same 100.0 scale
    for raw_p in [10_000_u64, 10_020, 9_990, 10_010] {
        monitor.save_price(Price(raw_p));
    }

    // Define deterministic simulation steps: (step_id, offset_ms, side, raw_price, qty)
    let steps: &[(u64, u64, Side, u64, u64)] = &[
        // Step 1: Large buy fills 18 units at 100.50 -> triggers via trade volume (>= 15) and elapsed time
        (1, 250, Side::Buy, 10_050, 18),
        // Step 2: Small passive bid 50ms later -> minor update, should be ignored if no threshold crossed
        (2, 300, Side::Buy, 9_960, 2),
        // Step 3: Price moves above 1% threshold after >= 200ms -> triggers risk recalculation
        (3, 550, Side::Sell, 9_850, 10),
    ];

    for &(order_id, offset_ms, side, raw_price, qty) in steps {
        let now = base_time + Duration::from_millis(offset_ms);
        let order = OrderBuilder::new()
            .id(order_id)
            .side(side)
            .price(raw_price)
            .quantity(qty)
            .build()?;

        let trades = book.add_order(order)?;
        let current_price = trades
            .last()
            .map(|t| scaled_price(t.price.0))
            .unwrap_or_else(|| scaled_price(raw_price));

        monitor.save_price(Price(raw_price));

        info!(
            step = order_id,
            offset_ms,
            current_price,
            trades_count = trades.len(),
            "Processed order book step"
        );

        if monitor.should_recalculate(&book, &trades, current_price, now) {
            let results = monitor.compute_risk_parallel(&weights, z, alpha, &horizons)?;
            for (h, metrics) in results {
                info!(
                    step = order_id,
                    horizon = h,
                    vol = metrics.volatility.value(),
                    var = metrics.var.value(),
                    es = metrics.expected_shortfall.value(),
                    "Updated RiskMetrics"
                );
            }
        } else {
            warn!(step = order_id, "No recalculation triggered for step");
        }
    }

    Ok(())
}


