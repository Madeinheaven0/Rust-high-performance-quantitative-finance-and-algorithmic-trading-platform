use std::collections::VecDeque;
use crate::errors::AnalyticsError;
use ndarray::{Array1, Array2};
use quant_book::types::Price;

/// Validated (T x N) price matrix with T >= 2, N >= 1, and strictly positive finite prices.
#[derive(Debug, Clone, PartialEq)]
pub struct PriceMatrix(pub Array2<f64>);

impl PriceMatrix {
    /// Creates a new `PriceMatrix` after validating dimensions and price values.
    pub fn new(array: Array2<f64>) -> Result<Self, AnalyticsError> {
        let (rows, cols) = array.dim();
        if rows < 2 {
            return Err(AnalyticsError::InvalidStepNumber(rows));
        }
        if cols < 1 {
            return Err(AnalyticsError::InvalidStepNumber(cols));
        }
        if array.iter().any(|&val| !val.is_finite() || val <= 0.0) {
            return Err(AnalyticsError::InvalidPrice);
        }
        Ok(Self(array))
    }

    /// Returns the number of time observations (`T`).
    pub fn n_rows(&self) -> usize {
        self.0.nrows()
    }

    /// Returns the number of assets or series (`N`).
    pub fn n_cols(&self) -> usize {
        self.0.ncols()
    }

    /// Returns a shared reference to the underlying `Array2<f64>`.
    pub fn as_array(&self) -> &Array2<f64> {
        &self.0
    }
}

/// Validated weight vector of length `N` with finite entries.
#[derive(Debug, Clone, PartialEq)]
pub struct Weights(pub Array1<f64>);

impl Weights {
    /// Creates a new `Weights` vector after validating non-empty length and finiteness.
    pub fn new(array: Array1<f64>) -> Result<Self, AnalyticsError> {
        if array.is_empty() {
            return Err(AnalyticsError::InvalidStepNumber(0));
        }
        if array.iter().any(|&w| !w.is_finite()) {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        Ok(Self(array))
    }

    /// Creates an equally weighted vector of length `n` (`1.0 / n` per asset).
    pub fn equal_weights(n: usize) -> Result<Self, AnalyticsError> {
        if n < 1 {
            return Err(AnalyticsError::InvalidStepNumber(n));
        }
        let w = 1.0 / (n as f64);
        Ok(Self(Array1::from_elem(n, w)))
    }

    /// Returns the number of weights.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns a shared reference to the underlying `Array1<f64>`.
    pub fn as_array(&self) -> &Array1<f64> {
        &self.0
    }
}

/// Validated normal quantile `z_alpha` (strictly positive and finite).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceZ(pub f64);

impl ConfidenceZ {
    /// Creates a new `ConfidenceZ` value.
    pub fn new(z: f64) -> Result<Self, AnalyticsError> {
        if !z.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if z <= 0.0 {
            return Err(AnalyticsError::InvalidRangeValue(z));
        }
        Ok(Self(z))
    }

    /// Returns the quantile value.
    pub fn value(&self) -> f64 {
        self.0
    }
}

/// Validated confidence level `alpha` in `(0.0, 1.0)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceAlpha(pub f64);

impl ConfidenceAlpha {
    /// Creates a new `ConfidenceAlpha` value strictly inside `(0.0, 1.0)`.
    pub fn new(alpha: f64) -> Result<Self, AnalyticsError> {
        if !alpha.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if alpha <= 0.0 || alpha >= 1.0 {
            return Err(AnalyticsError::InvalidRangeValue(alpha));
        }
        Ok(Self(alpha))
    }
    
    pub fn value(&self) -> f64 {
        self.0
    }

    /// Returns the tail probability `1.0 - alpha`.
    pub fn tail_probability(&self) -> f64 {
        1.0 - self.0
    }
}

/// Validated time horizon `h` (strictly positive and finite).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Horizon(pub f64);

impl Horizon {
    /// Creates a new `Horizon` value.
    pub fn new(h: f64) -> Result<Self, AnalyticsError> {
        if !h.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if h <= 0.0 {
            return Err(AnalyticsError::InvalidRangeValue(h));
        }
        Ok(Self(h))
    }

    /// Returns `sqrt(h)` for volatility scaling.
    pub fn sqrt(&self) -> f64 {
        self.0.sqrt()
    }
}

/// Validated `(T - 1) x N` log-return matrix with finite entries.
#[derive(Debug, Clone, PartialEq)]
pub struct LogReturns(pub Array2<f64>);

impl LogReturns {
    /// Creates a new `LogReturns` matrix after checking dimensions and finiteness.
    pub fn new(array: Array2<f64>) -> Result<Self, AnalyticsError> {
        let (rows, cols) = array.dim();
        if rows < 1 {
            return Err(AnalyticsError::InvalidStepNumber(rows));
        }
        if cols < 1 {
            return Err(AnalyticsError::InvalidStepNumber(cols));
        }
        if array.iter().any(|&r| !r.is_finite()) {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        Ok(Self(array))
    }

    /// Returns a shared reference to the underlying `Array2<f64>`.
    pub fn as_array(&self) -> &Array2<f64> {
        &self.0
    }
}

/// Validated square `(N x N)` covariance matrix with finite entries.
#[derive(Debug, Clone, PartialEq)]
pub struct CovarianceMatrix(pub Array2<f64>);

impl CovarianceMatrix {
    /// Creates a new square `CovarianceMatrix` after validating shape and finiteness.
    pub fn new(array: Array2<f64>) -> Result<Self, AnalyticsError> {
        let (rows, cols) = array.dim();
        if rows < 1 || cols < 1 {
            return Err(AnalyticsError::InvalidStepNumber(rows.min(cols)));
        }
        if rows != cols {
            return Err(AnalyticsError::DimensionMismatch {
                expected: rows,
                actual: cols,
            });
        }
        if array.iter().any(|&val| !val.is_finite()) {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        Ok(Self(array))
    }

    /// Returns the dimension `N` of the square matrix.
    pub fn size(&self) -> usize {
        self.0.nrows()
    }

    /// Returns a shared reference to the underlying `Array2<f64>`.
    pub fn as_array(&self) -> &Array2<f64> {
        &self.0
    }
}

/// Validated non-negative finite portfolio variance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortfolioVariance(pub f64);

impl PortfolioVariance {
    /// Creates a new `PortfolioVariance`.
    pub fn new(value: f64) -> Result<Self, AnalyticsError> {
        if !value.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if value < 0.0 {
            return Err(AnalyticsError::NegativeValue);
        }
        Ok(Self(value))
    }

    /// Returns the variance value.
    pub fn value(&self) -> f64 {
        self.0
    }
}

/// Validated non-negative finite portfolio volatility (`sqrt(variance)`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortfolioVolatility(pub f64);

impl PortfolioVolatility {
    /// Creates a new `PortfolioVolatility`.
    pub fn new(value: f64) -> Result<Self, AnalyticsError> {
        if !value.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if value < 0.0 {
            return Err(AnalyticsError::NegativeValue);
        }
        Ok(Self(value))
    }

    /// Returns the volatility value.
    pub fn value(&self) -> f64 {
        self.0
    }
}

/// Validated non-negative finite parametric Value at Risk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParametricVar(pub f64);

impl ParametricVar {
    /// Creates a new `ParametricVar`.
    pub fn new(value: f64) -> Result<Self, AnalyticsError> {
        if !value.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if value < 0.0 {
            return Err(AnalyticsError::NegativeValue);
        }
        Ok(Self(value))
    }

    /// Returns the VaR value.
    pub fn value(&self) -> f64 {
        self.0
    }
}

/// Validated non-negative finite Gaussian Expected Shortfall.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpectedShortfall(pub f64);

impl ExpectedShortfall {
    /// Creates a new `ExpectedShortfall`.
    pub fn new(value: f64) -> Result<Self, AnalyticsError> {
        if !value.is_finite() {
            return Err(AnalyticsError::NoInfiniteValue);
        }
        if value < 0.0 {
            return Err(AnalyticsError::NegativeValue);
        }
        Ok(Self(value))
    }

    /// Returns the Expected Shortfall value.
    pub fn value(&self) -> f64 {
        self.0
    }
}

/// Risk parameters shared across VaR and Expected Shortfall calculations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RiskParams {
    pub confidence_z: ConfidenceZ,
    pub confidence_alpha: ConfidenceAlpha,
    pub horizon: Horizon,
}

/// Computed risk analytics output for a matrix and weight vector.
#[derive(Debug, Clone, PartialEq)]
pub struct RiskMetrics {
    pub covariance: CovarianceMatrix,
    pub variance: PortfolioVariance,
    pub volatility: PortfolioVolatility,
    pub var: ParametricVar,
    pub expected_shortfall: ExpectedShortfall,
}


/// Rolling price history for `N` assets producing a validated `(T x N)` `PriceMatrix`.
#[derive(Debug)]
pub struct HistoryPrices {
    pub archive: VecDeque<Vec<f64>>,
    pub latest_prices: Vec<Option<f64>>,
    pub max_size: usize,
    pub n_assets: usize,
}

impl HistoryPrices {
    pub fn new(max_size: usize, n_assets: usize) -> Result<Self, AnalyticsError> {
        if max_size < 2 {
            return Err(AnalyticsError::InvalidStepNumber(max_size));
        }
        if n_assets < 1 {
            return Err(AnalyticsError::InvalidStepNumber(n_assets));
        }

        Ok(Self {
            archive: VecDeque::with_capacity(max_size),
            latest_prices: vec![None; n_assets],
            max_size,
            n_assets,
        })
    }

    /// Updates `asset_idx` with `price` and pushes a synchronized `N`-element snapshot
    /// once all assets have at least one observed price.
    pub fn archive_asset_price(&mut self, asset_idx: usize, price: f64) -> Result<bool, AnalyticsError> {
        if asset_idx >= self.n_assets {
            return Err(AnalyticsError::DimensionMismatch {
                expected: self.n_assets,
                actual: asset_idx + 1,
            });
        }
        if !price.is_finite() || price <= 0.0 {
            return Err(AnalyticsError::InvalidPrice);
        }

        self.latest_prices[asset_idx] = Some(price);

        let Some(snapshot) = self
            .latest_prices
            .iter()
            .copied()
            .collect::<Option<Vec<f64>>>()
        else {
            return Ok(false);
        };

        self.push_snapshot(snapshot)?;
        Ok(true)
    }

    /// Pushes a complete `N`-asset price snapshot into the rolling window.
    pub fn push_snapshot(&mut self, snapshot: Vec<f64>) -> Result<(), AnalyticsError> {
        if snapshot.len() != self.n_assets {
            return Err(AnalyticsError::DimensionMismatch {
                expected: self.n_assets,
                actual: snapshot.len(),
            });
        }
        if snapshot.iter().any(|&p| !p.is_finite() || p <= 0.0) {
            return Err(AnalyticsError::InvalidPrice);
        }

        if self.archive.len() >= self.max_size {
            self.archive.pop_front();
        }
        self.archive.push_back(snapshot);
        Ok(())
    }

    pub fn is_full(&self) -> bool {
        self.archive.len() == self.max_size
    }

    pub fn to_price_matrix(&self) -> Result<PriceMatrix, AnalyticsError> {
        let rows = self.archive.len();
        let cols = self.n_assets;
        let mut flat = Vec::with_capacity(rows * cols);
        for row in &self.archive {
            flat.extend_from_slice(row);
        }
        let array = Array2::from_shape_vec((rows, cols), flat)
            .map_err(|_| AnalyticsError::InvalidStepNumber(rows))?;
        PriceMatrix::new(array)
    }
}