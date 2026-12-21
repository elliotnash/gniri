// SPDX-License-Identifier: GPL-3.0-or-later

//! gniri's backends, a module per system service: its state, the logic on it
//! and the backend that talks to the system. No GTK here.

pub mod activation;
pub mod app_actions;
pub mod apps;
pub mod audio;
pub mod auth;
pub mod bluetooth;
pub mod brightness;
pub mod bus;
pub mod caffeine;
pub mod capture;
pub mod claude;
mod collate;
pub mod desktop_entry;
pub mod events;
pub mod fixture;
pub mod idle;
mod key_file;
pub mod keyboard;
pub mod logind;
pub mod lyrics;
pub mod model;
pub mod mpris;
pub mod network;
pub mod night_light;
pub mod niri;
pub mod notifications;
mod object_manager;
pub mod picture;
pub mod polkit;
pub mod power;
pub mod process_app;
pub mod program;
pub mod rfkill;
pub mod search;
pub mod session;
pub mod state;
pub mod thread;
pub mod toggles;
pub mod tray;
pub mod user;
pub mod values;
mod wayland;
pub mod web;
pub mod world_clocks;

pub use bus::Bus;
pub use fixture::Fixture;
pub use model::{Link, Model};
