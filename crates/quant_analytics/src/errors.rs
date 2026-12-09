use thiserror::Error;
use polars::error::PolarsError;

#[derive(Debug, Error)]
pub enum DataFrameError {
    #[error("The bids in the limit order book is empty")]
    EmptyLimitOrderBookBid,
    #[error("The ask in the limit order book is empty")]
    EmptyLimitOrderBookAsk,
    #[error("The Vector of trades is empty")]
    EmptyTradesVector,
    #[error("The column names is empty")]
    EmptyColumnName,
    #[error("Give an asset name")]
    NoAssetName,
    #[error("The asset {0} is missing in the dataframe")]
    AssetIsNotInDataframe(String),

    #[error("Polars error: {0}")]
    Polars(#[from] PolarsError),
}