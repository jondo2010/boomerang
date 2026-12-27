use rx::prelude::*;

#[derive(Resources)]
pub struct Limits {
    limit: Deadline,
}
impl Default for Limits {
    fn default() -> Self {
        Self { limit: Deadline(0) }
    }
}
#[derive(Reactor)]
#[reactor(resources=Limits)]
pub struct Timed(pub u32, pub u32, pub u32);
#[reactions]
impl Timed {
    #[init]
    fn new(_: ()) -> Self {
        Self(0, 0, 0)
    }
    #[reaction(startup)]
    #[deadline(limit, policy = Skip)]
    #[effect]
    fn skip_on_miss(&mut self) {
        self.2 += 1;
    }
    #[reaction(startup)]
    #[deadline(limit, late)]
    #[effect(RegisterWrite)]
    fn body(&mut self) -> DirectOutcome {
        self.0 += 1;
        DirectOutcome::Unchanged
    }
    #[effect(RegisterWrite)]
    fn late(&mut self) -> DirectOutcome {
        self.1 += 1;
        DirectOutcome::Committed
    }
}
