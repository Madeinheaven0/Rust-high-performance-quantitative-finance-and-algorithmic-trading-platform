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

/// Multi-asset risk monitor tracking `N` order books and a `(T x N)` price matrix.
#[derive(Debug)]
pub struct BookRiskMonitor {
    pub history: HistoryPrices,
    pub last_triggered_prices: Vec<Option<f64>>,
    pub last_book_depth: Option<u64>,
    pub last_trigger_time: Option<Instant>,
    pub thresholds: RiskThresholds,
}

impl BookRiskMonitor {
    pub fn new(
        history_size: usize,
        n_assets: usize,
        thresholds: RiskThresholds,
    ) -> Result<Self, AnalyticsError> {
        Ok(Self {
            history: HistoryPrices::new(history_size, n_assets)?,
            last_triggered_prices: vec![None; n_assets],
            last_book_depth: None,
            last_trigger_time: None,
            thresholds,
        })
    }

    pub fn save_asset_price(&mut self, asset_idx: usize, price: f64) -> Result<bool, AnalyticsError> {
        self.history.archive_asset_price(asset_idx, price)
    }

    pub fn total_books_depth(books: &[&LimitOrderBook]) -> u64 {
        books.iter().fold(0_u64, |acc, book| {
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
            acc.saturating_add(bids_qty.saturating_add(asks_qty))
        })
    }

    pub fn alert_any_price_change(
        current_prices: &[f64],
        previous_prices: &[Option<f64>],
        threshold: f64,
    ) -> bool {
        current_prices
            .iter()
            .zip(previous_prices.iter())
            .any(|(&actual, prev_opt)| match prev_opt {
                Some(prev) if prev > &0.0 && actual.is_finite() && prev.is_finite() => {
                    ((actual - prev) / prev).abs() >= threshold
                }
                _ => false,
            })
    }

    pub fn alert_liquidity_change(trades: &[Trade], threshold: u64) -> bool {
        let total_qty: u64 = trades.iter().map(|t| t.quantity.0).sum();
        total_qty >= threshold
    }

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

    pub fn alert_elapsed_time(last_time: Option<Instant>, min_elapsed: Duration, now: Instant) -> bool {
        match last_time {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= min_elapsed,
        }
    }

    pub fn build_price_matrix(&self) -> Result<PriceMatrix, AnalyticsError> {
        self.history.to_price_matrix()
    }

    #[instrument(skip(self, books, trades, current_prices), fields(trades_count = trades.len(), n_assets = self.history.n_assets))]
    pub fn should_recalculate(
        &mut self,
        books: &[&LimitOrderBook],
        trades: &[Trade],
        current_prices: &[f64],
        now: Instant,
    ) -> Result<bool, AnalyticsError> {
        if current_prices.len() != self.history.n_assets {
            return Err(AnalyticsError::DimensionMismatch {
                expected: self.history.n_assets,
                actual: current_prices.len(),
            });
        }

        let current_depth = Self::total_books_depth(books);
        let price_alert = Self::alert_any_price_change(
            current_prices,
            &self.last_triggered_prices,
            self.thresholds.price_change_pct,
        );
        let liquidity_alert = Self::alert_liquidity_change(trades, self.thresholds.min_trade_volume);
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
            "Multi-asset alert evaluation"
        );

        if triggered {
            for (slot, &p) in self.last_triggered_prices.iter_mut().zip(current_prices.iter()) {
                *slot = Some(p);
            }
            self.last_book_depth = Some(current_depth);
            self.last_trigger_time = Some(now);
            info!("Major multi-asset update detected: risk recalculation triggered");
        } else {
            warn!("Minor multi-asset update ignored");
        }

        Ok(triggered)
    }

    #[instrument(skip(self, weights, horizons), fields(horizons_count = horizons.len()))]
    pub fn compute_risk_parallel(
        &self,
        weights: &Weights,
        z: ConfidenceZ,
        alpha: ConfidenceAlpha,
        horizons: &[f64],
    ) -> Result<Vec<(f64, RiskMetrics)>, AnalyticsError> {
        let price_matrix = self.build_price_matrix()?;
        if weights.len() != price_matrix.n_cols() {
            return Err(AnalyticsError::DimensionMismatch {
                expected: price_matrix.n_cols(),
                actual: weights.len(),
            });
        }

        let returns = log_returns(&price_matrix)?;
        let cov = covariance_matrix(returns)?;
        let var = portfolio_variance(weights.clone(), cov.clone())?;
        let vol = portfolio_volatility(var)?;

        info!(
            rows = price_matrix.n_rows(),
            cols = price_matrix.n_cols(),
            "Launching parallel multi-asset horizon risk computation"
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
                let metrics = metrics_risk(cov.clone(), var, vol, p_var, es, params)?;
                Ok((h_raw, metrics))
            })
            .collect()
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::array;
    use quant_book::types::{OrderBuilder, Side, TradeBuilder};
    use rstest::rstest;

    fn sample_thresholds() -> RiskThresholds {
        RiskThresholds {
            price_change_pct: 0.02, // 2.0% move
            min_trade_volume: 10,   // 10 units total executed
            depth_change_pct: 0.25, // 25% total depth shift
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

    // --- 1. Rolling HistoryPrices Tests (N = 1 and N > 1) ---

    #[test]
    fn rolling_history_single_asset_evicts_oldest_and_builds_t_by_one_matrix() {
        let mut monitor = BookRiskMonitor::new(3, 1, sample_thresholds()).unwrap();
        assert!(!monitor.history.is_full());

        for p in [100.0, 102.0, 104.0, 106.0] {
            let pushed = monitor.save_asset_price(0, p).unwrap();
            assert!(pushed);
        }

        assert!(monitor.history.is_full());
        assert_eq!(monitor.history.archive.len(), 3);

        let matrix = monitor.build_price_matrix().unwrap();
        assert_eq!(matrix.n_rows(), 3);
        assert_eq!(matrix.n_cols(), 1);
    }

    #[test]
    fn rolling_history_multi_asset_syncs_snapshots_and_builds_t_by_n_matrix() {
        let mut monitor = BookRiskMonitor::new(3, 2, sample_thresholds()).unwrap();

        // Only asset 0 seen so far -> snapshot not complete yet
        assert!(!monitor.save_asset_price(0, 100.0).unwrap());
        // Now asset 1 is seen -> first (100.0, 200.0) snapshot pushed
        assert!(monitor.save_asset_price(1, 200.0).unwrap());

        // Subsequent asynchronous updates carry forward latest known prices
        assert!(monitor.save_asset_price(0, 101.0).unwrap());
        assert!(monitor.save_asset_price(1, 202.0).unwrap());
        assert!(monitor.save_asset_price(0, 103.0).unwrap());

        assert!(monitor.history.is_full());
        let matrix = monitor.build_price_matrix().unwrap();
        assert_eq!(matrix.n_rows(), 3);
        assert_eq!(matrix.n_cols(), 2);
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
            BookRiskMonitor::alert_any_price_change(&[actual], &[Some(previous)], threshold),
            expected
        );
    }

    #[test]
    fn multi_asset_price_alert_triggers_if_any_asset_crosses_threshold() {
        let prev = vec![Some(100.0), Some(200.0)];
        // Asset 0 moves +0.5%, Asset 1 moves +2.5% (>= 2.0%) -> true
        assert!(BookRiskMonitor::alert_any_price_change(
            &[100.5, 205.0],
            &prev,
            0.02
        ));
        // Both move less than 2.0% -> false
        assert!(!BookRiskMonitor::alert_any_price_change(
            &[101.0, 202.0],
            &prev,
            0.02
        ));
    }

    // --- 3. Trade Liquidity Alert Tests ---

    #[test]
    fn liquidity_alert_sums_trade_quantities() {
        let trades = vec![make_trade(1, 100, 4), make_trade(2, 101, 6)];
        assert!(BookRiskMonitor::alert_liquidity_change(&trades, 10));
        assert!(!BookRiskMonitor::alert_liquidity_change(&trades, 11));
        assert!(!BookRiskMonitor::alert_liquidity_change(&[], 1));
    }

    // --- 4. Order Book Depth Alert Tests ---

    #[test]
    fn depth_alert_tracks_relative_total_book_quantity() {
        let book_a = seed_book_with_depth(30, 20); // 50
        let book_b = seed_book_with_depth(25, 25); // 50
        let depth_initial = BookRiskMonitor::total_books_depth(&[&book_a, &book_b]);
        assert_eq!(depth_initial, 100);

        assert!(!BookRiskMonitor::alert_depth_change(depth_initial, None, 0.25));

        // 20% drop (100 -> 80) is below 25% threshold -> false
        let book_small_drop = seed_book_with_depth(40, 40);
        let depth_small = BookRiskMonitor::total_books_depth(&[&book_small_drop]);
        assert!(!BookRiskMonitor::alert_depth_change(
            depth_small,
            Some(depth_initial),
            0.25
        ));

        // 30% drop (100 -> 70) meets 25% threshold -> true
        let book_large_drop = seed_book_with_depth(30, 40);
        let depth_large = BookRiskMonitor::total_books_depth(&[&book_large_drop]);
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

        assert!(BookRiskMonitor::alert_elapsed_time(None, min_elapsed, t0));
        assert!(!BookRiskMonitor::alert_elapsed_time(
            Some(t0),
            min_elapsed,
            t0 + Duration::from_millis(499)
        ));
        assert!(BookRiskMonitor::alert_elapsed_time(
            Some(t0),
            min_elapsed,
            t0 + Duration::from_millis(500)
        ));
    }

    // --- 6. Combined Orchestration & Parallel Risk Calculation ---

    #[test]
    fn should_recalculate_updates_state_and_runs_parallel_risk_multi_asset() {
        let mut monitor = BookRiskMonitor::new(5, 2, sample_thresholds()).unwrap();
        let book_0 = seed_book_with_depth(50, 50);
        let book_1 = seed_book_with_depth(50, 50);
        let t0 = Instant::now();

        let snapshots = [
            [100.0, 200.0],
            [101.0, 199.0],
            [99.0, 201.0],
            [100.5, 202.0],
            [101.0, 203.0],
        ];
        for [p0, p1] in snapshots {
            monitor.save_asset_price(0, p0).unwrap();
            monitor.save_asset_price(1, p1).unwrap();
        }

        let triggered_first = monitor
            .should_recalculate(&[&book_0, &book_1], &[], &[101.0, 203.0], t0)
            .unwrap();
        assert!(triggered_first);
        assert_eq!(monitor.last_triggered_prices, vec![Some(101.0), Some(203.0)]);
        assert_eq!(monitor.last_book_depth, Some(200));
        assert_eq!(monitor.last_trigger_time, Some(t0));

        // Follow-up within min_elapsed with small moves -> false
        let triggered_second = monitor
            .should_recalculate(
                &[&book_0, &book_1],
                &[],
                &[101.1, 203.2],
                t0 + Duration::from_millis(100),
            )
            .unwrap();
        assert!(!triggered_second);

        // Mismatched weights length is rejected
        let bad_weights = Weights::new(array![1.0]).unwrap();
        let z = ConfidenceZ::new(1.6448536269514722).unwrap();
        let alpha = ConfidenceAlpha::new(0.95).unwrap();
        assert!(matches!(
            monitor.compute_risk_parallel(&bad_weights, z, alpha, &[1.0, 4.0]),
            Err(AnalyticsError::DimensionMismatch {
                expected: 2,
                actual: 1
            })
        ));

        let weights = Weights::equal_weights(2).unwrap();
        let results = monitor
            .compute_risk_parallel(&weights, z, alpha, &[1.0, 4.0])
            .unwrap();

        assert_eq!(results.len(), 2);
        assert!(results[1].1.var.value() > results[0].1.var.value());
        assert!(results[0].1.expected_shortfall.value() > results[0].1.var.value());
    }
}