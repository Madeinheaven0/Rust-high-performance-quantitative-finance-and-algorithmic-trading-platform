use std::time::{Duration, Instant};
use crate::errors::AnalyticsError;
use crate::types::{
    ConfidenceAlpha, ConfidenceZ, HistoryPrices, Horizon, PriceMatrix, RiskMetrics, RiskParams,
    Weights,
};
use quant_book::order_book::LimitOrderBook;
use quant_book::types::{Price, Trade};
use rayon::prelude::*;
use tracing::{debug, info, instrument, warn};
use crate::analytics::{covariance_matrix, expected_shortfall, log_returns, metrics_risk, parametric_var, portfolio_variance, portfolio_volatility};

/// Thresholds for determining when an update to the order book is considered significant.
#[derive(Debug, Clone, Copy)]
pub struct RiskThresholds {
    /// Minimum relative price variation (e.g., `0.01` = 1%).
    pub price_change_pct: f64,
    /// Minimum total volume executed on recent trades.
    pub min_trade_volume: u64,
    /// Minimum relative change in the total depth of the order book (e.g., `0.20` = 20%).
    pub depth_change_pct: f64,
    /// Minimum time elapsed since the last trigger event.
    pub min_elapsed: Duration,
}

/// Orchestrator tracking state linked to the order book for a single asset (`N = 1`).
#[derive(Debug)]
pub struct BookRiskMonitor {
    pub history: HistoryPrices,
    pub last_triggered_price: Option<f64>,
    pub last_book_depth: Option<u64>,
    pub last_trigger_time: Option<Instant>,
    pub thresholds: RiskThresholds,
}

impl BookRiskMonitor {
    pub fn new(history_size: usize, thresholds: RiskThresholds) -> Result<Self, AnalyticsError> {
        Ok(Self {
            history: HistoryPrices::new(history_size)?,
            last_triggered_price: None,
            last_book_depth: None,
            last_trigger_time: None,
            thresholds,
        })
    }

    /// Records a price in the rolling history window (`max_size` enforced by `HistoryPrices`).
    pub fn save_price(&mut self, price: Price) {
        self.history.archive_price(price);
    }

    /// Calculates the total quantity available across the bids and asks in the order book.
    pub fn total_book_depth(book: &LimitOrderBook) -> u64 {
        let bids_qty: u64 = book
            .bids
            .values()
            .flat_map(|q| q.iter())
            .map(|o| o.quantity.0)
            .sum();
        let asks_qty: u64 = book
            .asks
            .values()
            .flat_map(|q| q.iter())
            .map(|o| o.quantity.0)
            .sum();
        bids_qty.saturating_add(asks_qty)
    }

    /// Alert if the relative price change exceeds `threshold`.
    pub fn alert_price_change(actual: f64, previous: f64, threshold: f64) -> bool {
        if previous <= 0.0 || !actual.is_finite() || !previous.is_finite() {
            return false;
        }
        ((actual - previous) / previous).abs() >= threshold
    }

    /// Alert if the total volume of trades exceeds `threshold`.
    pub fn alert_liquidity_change(trades: &[Trade], threshold: u64) -> bool {
        let total_qty: u64 = trades.iter().map(|t| t.quantity.0).sum();
        total_qty >= threshold
    }

    /// Alert if the total depth of the order book has changed by at least `threshold` (in proportional terms).
    pub fn alert_depth_change(current_depth: u64, previous_depth: Option<u64>, threshold: f64) -> bool {
        match previous_depth {
            None => false,
            Some(prev) if prev == 0 => current_depth > 0,
            Some(prev) => {
                let diff = (current_depth as f64 - prev as f64).abs();
                (diff / (prev as f64)) >= threshold
            }
        }
    }

    /// Alert if the time elapsed since `last_time` is greater than or equal to `min_elapsed`.
    pub fn alert_elapsed_time(last_time: Option<Instant>, min_elapsed: Duration, now: Instant) -> bool {
        match last_time {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= min_elapsed,
        }
    }

    /// Indicates whether the archive has reached its target capacity (`max_size`).
    pub fn archive_full(history: &HistoryPrices) -> bool {
        history.is_full()
    }

    /// Builds a validated `(T x 1)` `PriceMatrix` from the current price history.
    pub fn build_price_matrix(&self) -> Result<PriceMatrix, AnalyticsError> {
        self.history.to_price_matrix()
    }

    /// Evaluates whether the current event warrants a risk recalculation.
    #[instrument(skip(self, book, trades), fields(trades_count = trades.len(), history_len = self.history.archive.len()))]
    pub fn should_recalculate(
        &mut self,
        book: &LimitOrderBook,
        trades: &[Trade],
        current_price_f64: f64,
        now: Instant,
    ) -> bool {
        let current_depth = Self::total_book_depth(book);

        let price_alert = self
            .last_triggered_price
            .map(|prev| {
                Self::alert_price_change(current_price_f64, prev, self.thresholds.price_change_pct)
            })
            .unwrap_or(false);

        let liquidity_alert =
            Self::alert_liquidity_change(trades, self.thresholds.min_trade_volume);

        let depth_alert = Self::alert_depth_change(
            current_depth,
            self.last_book_depth,
            self.thresholds.depth_change_pct,
        );

        let time_alert =
            Self::alert_elapsed_time(self.last_trigger_time, self.thresholds.min_elapsed, now);

        let triggered = price_alert || liquidity_alert || depth_alert || time_alert;

        debug!(
            price_alert,
            liquidity_alert,
            depth_alert,
            time_alert,
            current_depth,
            triggered,
            "Evaluation of order book alerts"
        );

        if triggered {
            self.last_triggered_price = Some(current_price_f64);
            self.last_book_depth = Some(current_depth);
            self.last_trigger_time = Some(now);
            info!("Major update detected: risk recalculation triggered");
        } else {
            warn!("Minor update ignored");
        }

        triggered
    }

    /// Computes risk metrics in parallel across multiple time horizons using `rayon`.
    #[instrument(skip(self, weights, horizons), fields(horizons_count = horizons.len()))]
    pub fn compute_risk_parallel(
        &self,
        weights: &Weights,
        z: ConfidenceZ,
        alpha: ConfidenceAlpha,
        horizons: &[f64],
    ) -> Result<Vec<(f64, RiskMetrics)>, AnalyticsError> {
        let price_matrix = self.build_price_matrix()?;
        let returns = log_returns(&price_matrix)?;
        let cov = covariance_matrix(returns)?;
        let var = portfolio_variance(weights.clone(), cov.clone())?;
        let vol = portfolio_volatility(var)?;

        info!(
            rows = price_matrix.n_rows(),
            cols = price_matrix.n_cols(),
            "Launching parallel horizon risk computation"
        );

        horizons
            .par_iter()
            .map(|&h_raw| {
                let horizon = Horizon::new(h_raw)?;
                let params = RiskParams {
                    confidence_z: z,
                    confidence_alpha: alpha,
                    horizon,
                };
                let p_var = parametric_var(vol, z, horizon)?;
                let es = expected_shortfall(vol, params)?;
                let metrics = metrics_risk(
                    cov.clone(),
                    var,
                    vol,
                    p_var,
                    es,
                    params,
                )?;
                Ok((h_raw, metrics))
            })
            .collect()
    }
}



#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::array;
    use quant_book::types::{OrderBuilder, Quantity, Side, TradeBuilder};
    use rstest::rstest;

    fn sample_thresholds() -> RiskThresholds {
        RiskThresholds {
            price_change_pct: 0.02,       // 2.0% move
            min_trade_volume: 10,         // 10 units total executed
            depth_change_pct: 0.25,       // 25% total depth shift
            min_elapsed: Duration::from_secs(5),
        }
    }

    fn make_trade(id: u64, price: u64, qty: u64) -> Trade {
        TradeBuilder::new()
            .seller_id(id * 10 + 1)
            .buyer_id(id * 10 + 2)
            .price(price)
            .quantity(qty)
            .build()
            .unwrap()
    }

    fn seed_book_with_depth(bid_qty: u64, ask_qty: u64) -> LimitOrderBook {
        let mut book = LimitOrderBook::new();
        if bid_qty > 0 {
            let bid = OrderBuilder::new()
                .id(1)
                .side(Side::Buy)
                .price(99)
                .quantity(bid_qty)
                .build()
                .unwrap();
            let _ = book.add_order(bid).unwrap();
        }
        if ask_qty > 0 {
            let ask = OrderBuilder::new()
                .id(2)
                .side(Side::Sell)
                .price(101)
                .quantity(ask_qty)
                .build()
                .unwrap();
            let _ = book.add_order(ask).unwrap();
        }
        book
    }

    // --- 1. Rolling HistoryPrices Tests ---

    #[test]
    fn rolling_history_evicts_oldest_and_builds_t_by_one_matrix() {
        let mut monitor = BookRiskMonitor::new(3, sample_thresholds()).unwrap();
        assert!(!BookRiskMonitor::archive_full(&monitor.history));

        for p in [100_u64, 102, 104, 106] {
            monitor.save_price(Price(p));
        }

        assert!(BookRiskMonitor::archive_full(&monitor.history));
        assert_eq!(monitor.history.archive.len(), 3);

        let expected: Vec<f64> = monitor.history.archive.iter().copied().collect();
        assert_eq!(expected.len(), 3);

        let matrix = monitor.build_price_matrix().unwrap();
        assert_eq!(matrix.n_rows(), 3);
        assert_eq!(matrix.n_cols(), 1);
    }

    // --- 2. Price Change Alert Tests ---

    #[rstest]
    #[case(100.0, 100.0, 0.02, false)]
    #[case(101.9, 100.0, 0.02, false)]
    #[case(102.0, 100.0, 0.02, true)]
    #[case(97.5, 100.0, 0.02, true)]
    #[case(150.0, 0.0, 0.02, false)]
    #[case(f64::NAN, 100.0, 0.02, false)]
    fn price_change_alert_thresholds_and_guards(
        #[case] actual: f64,
        #[case] previous: f64,
        #[case] threshold: f64,
        #[case] expected: bool,
    ) {
        assert_eq!(
            BookRiskMonitor::alert_price_change(actual, previous, threshold),
            expected
        );
    }

    // --- 3. Trade Liquidity Alert Tests ---

    #[test]
    fn liquidity_alert_sums_trade_quantities() {
        let trades = vec![
            make_trade(1, 100, 4),
            make_trade(2, 101, 6),
        ];
        assert!(BookRiskMonitor::alert_liquidity_change(&trades, 10));
        assert!(!BookRiskMonitor::alert_liquidity_change(&trades, 11));
        assert!(!BookRiskMonitor::alert_liquidity_change(&[], 1));
    }

    // --- 4. Order Book Depth Alert Tests ---

    #[test]
    fn depth_alert_tracks_relative_total_book_quantity() {
        let book_initial = seed_book_with_depth(50, 50); // total = 100
        let depth_initial = BookRiskMonitor::total_book_depth(&book_initial);
        assert_eq!(depth_initial, 100);

        // No prior baseline -> false
        assert!(!BookRiskMonitor::alert_depth_change(depth_initial, None, 0.25));

        // 20% drop (100 -> 80) is below 25% threshold -> false
        let book_small_drop = seed_book_with_depth(40, 40); // total = 80
        let depth_small = BookRiskMonitor::total_book_depth(&book_small_drop);
        assert!(!BookRiskMonitor::alert_depth_change(
            depth_small,
            Some(depth_initial),
            0.25
        ));

        // 30% drop (100 -> 70) meets 25% threshold -> true
        let book_large_drop = seed_book_with_depth(30, 40); // total = 70
        let depth_large = BookRiskMonitor::total_book_depth(&book_large_drop);
        assert!(BookRiskMonitor::alert_depth_change(
            depth_large,
            Some(depth_initial),
            0.25
        ));
    }

    // --- 5. Elapsed Time Alert Tests ---

    #[test]
    fn elapsed_time_alert_triggers_initially_and_after_min_elapsed() {
        let t0 = Instant::now();
        let min_elapsed = Duration::from_millis(500);

        // First observation has no prior trigger -> true
        assert!(BookRiskMonitor::alert_elapsed_time(None, min_elapsed, t0));

        // 499ms later -> false
        assert!(!BookRiskMonitor::alert_elapsed_time(
            Some(t0),
            min_elapsed,
            t0 + Duration::from_millis(499)
        ));

        // 500ms later -> true
        assert!(BookRiskMonitor::alert_elapsed_time(
            Some(t0),
            min_elapsed,
            t0 + Duration::from_millis(500)
        ));
    }

    // --- 6. Combined Orchestration & Parallel Risk Calculation ---

    #[test]
    fn should_recalculate_updates_state_and_runs_parallel_risk() {
        let mut monitor = BookRiskMonitor::new(5, sample_thresholds()).unwrap();
        let book = seed_book_with_depth(50, 50);
        let t0 = Instant::now();

        for p in [100_u64, 101, 99, 100, 101] {
            monitor.save_price(Price(p));
        }

        // First call triggers immediately due to initial elapsed-time alert
        let triggered_first = monitor.should_recalculate(&book, &[], 101.0, t0);
        assert!(triggered_first);
        assert_eq!(monitor.last_triggered_price, Some(101.0));
        assert_eq!(monitor.last_book_depth, Some(100));
        assert_eq!(monitor.last_trigger_time, Some(t0));

        // Immediate follow-up with tiny price move, zero trade volume, same depth, < min_elapsed -> false
        let triggered_second = monitor.should_recalculate(
            &book,
            &[],
            101.2,
            t0 + Duration::from_millis(100),
        );
        assert!(!triggered_second);

        let weights = Weights::new(array![1.0]).unwrap();
        let z = ConfidenceZ::new(1.6448536269514722).unwrap();
        let alpha = ConfidenceAlpha::new(0.95).unwrap();
        let results = monitor
            .compute_risk_parallel(&weights, z, alpha, &[1.0, 4.0])
            .unwrap();

        assert_eq!(results.len(), 2);
        assert!(results[1].1.var.value() > results[0].1.var.value());
        assert!(results[0].1.expected_shortfall.value() > results[0].1.var.value());
    }
}