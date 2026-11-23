#![allow(non_snake_case, dead_code, clippy::too_many_arguments)]

pub mod arena;
pub mod beam;
pub mod cluster;
pub mod gpu_mc;
pub mod grid;
pub mod hk_vrp;
pub mod http_client;
pub mod json;
pub mod polish;
pub mod pool;
pub mod repr;
pub mod roles;
pub mod seeder;
pub mod server;
pub mod sim;
pub mod solver;
pub mod wire;

pub const ENGINE_VERSION: u32 = 3;
