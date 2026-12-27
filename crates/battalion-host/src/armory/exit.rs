// SPDX-License-Identifier: MPL-2.0
//! The OS ends (Exit). Every running app is stopped cleanly first: the app's `stop`, the app's
//! stop timeout, then its job. Then the OS goes. (Closing the window is not an exit: apps run on.)

use super::*;

impl Armory {
    /// Stop every running app, then return. Returns (id, error) of an app that could not be
    /// stopped; the exit goes on regardless (the OS's end closes every job anyway).
    pub fn exit_os(&self) -> Vec<(String, String)> {
        self.sup.stop_all()
    }

    /// APPS-COME-BACK-1: the OS ends and nobody chose Exit (Windows shuts down or restarts, or an installer's Restart Manager
    /// closes it): the running apps are noted first, so the next start runs them again, then stopped as at Exit.
    pub fn end_unasked(&self) -> Vec<(String, String)> {
        self.resume_add(self.os_running_apps());
        self.sup.stop_all()
    }
}
