use std::fs::File;
use std::path::Path;

use ndarray::Array2;
use polars::prelude::*;
use quant_book::order_book::LimitOrderBook;
use quant_book::types::Trade;

use crate::errors::DataFrameError;

// Maximum number of rows retained in memory during rolling retention cleanup.
const MAX_ROWS: usize = 252;

/// In-memory Polars time-series store for order book snapshots and aggregated trade metrics.
pub struct Database {
    pub data: DataFrame,
}

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Database {
    /// Initializes an empty `Database` with a predefined column schema.
    pub fn new() -> Self {
        Self {
            data: Self::empty_with_schema(),
        }
    }

    /// Creates an empty `DataFrame` carrying all expected market and order book columns.
    fn empty_with_schema() -> DataFrame {
        DataFrame::new(
            0,
            vec![
                Column::new("timestamp".into(), Vec::<i64>::new()),
                Column::new("asset".into(), Vec::<String>::new()),
                Column::new("last_price".into(), Vec::<f64>::new()),
                Column::new("total_volume".into(), Vec::<u64>::new()),
                Column::new("trade_count".into(), Vec::<u64>::new()),
                Column::new("best_bid".into(), Vec::<u64>::new()),
                Column::new("best_ask".into(), Vec::<u64>::new()),
                Column::new("mid_price".into(), Vec::<f64>::new()),
                Column::new("spread".into(), Vec::<u64>::new()),
                Column::new("best_volume_ratio".into(), Vec::<f64>::new()),
                Column::new("depth_ratio".into(), Vec::<f64>::new()),
                Column::new("imbalance".into(), Vec::<f64>::new()),
            ],
        )
            .expect("schema initialization must succeed")
    }

    /// Builds a single-row `DataFrame` from executed trades and the resulting order book state.
    fn build_event_row(
        &self,
        timestamp: i64,
        asset: &str,
        trades: &[Trade],
        book: &LimitOrderBook,
    ) -> Result<DataFrame, DataFrameError> {
        // Validate non-empty trades and both sides of the order book before computing metrics.
        if trades.is_empty() {
            return Err(DataFrameError::EmptyTradesVector);
        }
        if book.asks.is_empty() {
            return Err(DataFrameError::EmptyLimitOrderBookAsk);
        }
        if book.bids.is_empty() {
            return Err(DataFrameError::EmptyLimitOrderBookBid);
        }

        // Aggregate execution metrics across all trades triggered by the event.
        let trade_count = trades.len() as u64;
        let total_volume: u64 = trades.iter().map(|t| t.quantity.0).sum();
        let last_price: f64 = trades
            .last()
            .map(|t| t.price.0 as f64 / 100_000.0)
            .unwrap_or(0.0);

        // Capture top-of-book and liquidity state after matching completes.
        let best_bid = book.best_bid().unwrap_or(0);
        let best_ask = book.best_ask().unwrap_or(0);
        let mid_price = book.mid_price().unwrap_or(0.0);
        let spread = book.spread().unwrap_or(0);
        let best_volume_ratio = book.best_volume_ratio().unwrap_or(0.0);
        let depth_ratio = book.depth_ratio().unwrap_or(0.0);
        let imbalance = book.imbalance().unwrap_or(0.0);

        DataFrame::new(
            1,
            vec![
                Column::new("timestamp".into(), vec![timestamp]),
                Column::new("asset".into(), vec![asset.to_string()]),
                Column::new("last_price".into(), vec![last_price]),
                Column::new("total_volume".into(), vec![total_volume]),
                Column::new("trade_count".into(), vec![trade_count]),
                Column::new("best_bid".into(), vec![best_bid]),
                Column::new("best_ask".into(), vec![best_ask]),
                Column::new("mid_price".into(), vec![mid_price]),
                Column::new("spread".into(), vec![spread]),
                Column::new("best_volume_ratio".into(), vec![best_volume_ratio]),
                Column::new("depth_ratio".into(), vec![depth_ratio]),
                Column::new("imbalance".into(), vec![imbalance]),
            ],
        )
            .map_err(DataFrameError::from)
    }

    /// Appends a new event/snapshot row to the underlying `DataFrame`.
    pub fn insert_data(
        &mut self,
        timestamp: i64,
        asset: &str,
        trades: &[Trade],
        book: &LimitOrderBook,
    ) -> Result<(), DataFrameError> {
        let row_df = self.build_event_row(timestamp, asset, trades, book)?;
        self.data.extend(&row_df)?;
        Ok(())
    }

    /// Drops the oldest `rows` entries from the front of the `DataFrame`.
    pub fn delete_oldest(&mut self, rows: usize) -> PolarsResult<()> {
        let to_drop = rows.min(self.data.height());
        let remaining = self.data.height() - to_drop;
        self.data = self.data.slice(to_drop as i64, remaining);
        Ok(())
    }

    /// Trims excess historical rows so at most `MAX_ROWS` recent entries remain.
    pub fn clean_dataset(&mut self) -> Result<(), DataFrameError> {
        let height = self.data.height();
        if height > MAX_ROWS {
            let excess = height - MAX_ROWS;
            self.delete_oldest(excess)?;
        }
        Ok(())
    }

    /// Selects a subset of columns from the stored `DataFrame`.
    pub fn get_data(&self, columns: &[&str]) -> PolarsResult<DataFrame> {
        self.data.select(columns)
    }

    /// Filters rows matching a specific `asset` identifier.
    pub fn asset_filter(&self, asset_name: &str) -> Result<DataFrame, DataFrameError> {
        if asset_name.is_empty() {
            return Err(DataFrameError::NoAssetName);
        }

        if self.data.height() == 0 {
            return Ok(Self::empty_with_schema());
        }

        let mask = self.data.column("asset")?.str()?.equal(asset_name);

        self.data.filter(&mask).map_err(DataFrameError::from)
    }

    /// Converts a numeric `DataFrame` into a row-major `Array2<f64>` for matrix/risk analytics.
    pub fn df_to_array2(df: &DataFrame) -> PolarsResult<Array2<f64>> {
        let n_rows = df.height();
        let n_cols = df.width();

        if n_rows == 0 || n_cols == 0 {
            return Err(PolarsError::ComputeError(
                "DataFrame must have at least 1 row and 1 column to convert to Array2".into(),
            ));
        }

        let mut flat: Vec<f64> = Vec::with_capacity(n_rows * n_cols);

        // Cast every column to `Float64` and reject nulls or non-finite values early.
        let cols_f64: Vec<Vec<f64>> = df
            .columns()
            .iter()
            .map(|col| {
                let ca = col.cast(&DataType::Float64)?;
                let f64_ca = ca.f64()?;
                f64_ca
                    .iter()
                    .enumerate()
                    .map(|(idx, opt)| match opt {
                        Some(val) if val.is_finite() => Ok(val),
                        _ => Err(PolarsError::ComputeError(
                            format!(
                                "Non-finite or null value at row {idx} in column '{}'",
                                col.name()
                            )
                                .into(),
                        )),
                    })
                    .collect()
            })
            .collect::<PolarsResult<Vec<_>>>()?;

        // Pack elements in row-major order `(row, col)` to match `ndarray::Array2`.
        for row in 0..n_rows {
            for col_vec in &cols_f64 {
                flat.push(col_vec[row]);
            }
        }

        Array2::from_shape_vec((n_rows, n_cols), flat)
            .map_err(|e| PolarsError::ComputeError(e.to_string().into()))
    }

    /// Exports the current `DataFrame` to a CSV file.
    pub fn to_csv(&mut self, path: &Path) -> PolarsResult<()> {
        let mut file = File::create(path)?;
        CsvWriter::new(&mut file).finish(&mut self.data)?;
        Ok(())
    }

    /// Exports the current `DataFrame` to a Parquet file.
    pub fn to_parquet(&mut self, path: &Path) -> PolarsResult<()> {
        let file = File::create(path)?;
        ParquetWriter::new(file).finish(&mut self.data)?;
        Ok(())
    }
}