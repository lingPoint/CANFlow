/// Analysis-window set.
///
/// The shipping product opens two windows and never closes the last one.
/// Shortcuts Ctrl+Shift+N, Ctrl+W and Ctrl+Tab map onto [`Workspace::open`],
/// [`Workspace::close_active`] and [`Workspace::cycle`]. This milestone's
/// GPUI shell draws one window and still drives these rules.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WindowId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeepOneWindow;

#[derive(Clone, Debug)]
pub struct Workspace {
    next_id: u64,
    windows: Vec<WindowId>,
    active: usize,
}

impl Workspace {
    pub fn single() -> Self {
        Self::with_count(1)
    }

    /// Product default: two independent analysis windows.
    pub fn product_default() -> Self {
        Self::with_count(2)
    }

    fn with_count(count: usize) -> Self {
        let count = count.max(1);
        let windows = (1..=count as u64).map(WindowId).collect();
        Self {
            next_id: count as u64 + 1,
            windows,
            active: 0,
        }
    }

    pub fn open(&mut self) -> WindowId {
        let id = WindowId(self.next_id);
        self.next_id += 1;
        self.windows.push(id);
        self.active = self.windows.len() - 1;
        id
    }

    pub fn close_active(&mut self) -> Result<WindowId, KeepOneWindow> {
        if self.windows.len() <= 1 {
            return Err(KeepOneWindow);
        }
        let id = self.windows.remove(self.active);
        if self.active >= self.windows.len() {
            self.active = self.windows.len() - 1;
        }
        Ok(id)
    }

    pub fn cycle(&mut self) {
        if self.windows.is_empty() {
            return;
        }
        self.active = (self.active + 1) % self.windows.len();
    }

    pub fn select(&mut self, index: usize) {
        if index < self.windows.len() {
            self.active = index;
        }
    }

    pub fn active(&self) -> WindowId {
        self.windows[self.active]
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn windows(&self) -> &[WindowId] {
        &self.windows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_least_one_window_remains() {
        let mut workspace = Workspace::product_default();
        assert_eq!(workspace.len(), 2);
        assert!(workspace.close_active().is_ok());
        assert_eq!(workspace.len(), 1);
        assert_eq!(workspace.close_active(), Err(KeepOneWindow));
        assert_eq!(workspace.len(), 1);
    }

    #[test]
    fn open_and_cycle() {
        let mut workspace = Workspace::single();
        let first = workspace.active();
        let second = workspace.open();
        assert_eq!(workspace.active(), second);
        workspace.cycle();
        assert_eq!(workspace.active(), first);
        workspace.cycle();
        assert_eq!(workspace.active(), second);
        assert_eq!(workspace.active_index(), 1);
        workspace.select(0);
        assert_eq!(workspace.active(), first);
        workspace.select(9);
        assert_eq!(workspace.active(), first);
    }
}
