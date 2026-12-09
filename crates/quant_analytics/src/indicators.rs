use polars::prelude::*;
use crate::dataframe::Database;
use crate::errors::DataFrameError;

pub struct BollingerBands {
    pub upper: Column,
    pub mid: Column,
    pub lower: Column,
}

pub struct IndicatorsConfig {
    pub sma: Column,
    pub ema: Column,
    pub bollinger_bands: BollingerBands,
    pub rolling_vol: Column,
    pub rolling_spread: Column,
    pub rolling_imbalance: Column,
}

impl IndicatorsConfig {
    pub fn compute_sma(data: &DataFrame) {
        unimplemented!()
    }

    pub fn compute_ema(data: &DataFrame) {
        unimplemented!()
    }

    pub fn compute_rolling_vol(data: &DataFrame) {
        unimplemented!()
    }

    pub fn compute_rolling_spread(data: &DataFrame) {
        unimplemented!()
    }

    pub fn compute_rolling_imbalance(data: &DataFrame) {
        unimplemented!()
    }

    pub fn stack_indicators(data: &DataFrame) {
        unimplemented!()
    }

    pub fn compute_all(database: Database) {
        unimplemented!()
    }
}