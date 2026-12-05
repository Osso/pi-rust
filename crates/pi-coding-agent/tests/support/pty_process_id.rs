use crate::shared_pty::PtyChild;

impl PtyChild {
    pub fn id(&self) -> u32 {
        self.child.id()
    }
}
