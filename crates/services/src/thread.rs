// SPDX-License-Identifier: GPL-3.0-or-later

/// Runs `work` on a thread called `name`. False, having said why, if there
/// can be none.
pub fn spawn(name: &str, work: impl FnOnce() + Send + 'static) -> bool {
    match std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
    {
        Ok(_) => true,
        Err(error) => {
            eprintln!("gniri: cannot start the thread {name}: {error}");
            false
        }
    }
}
