use rx::prelude::*;

#[derive(Resources)]
pub struct Limits {
    #[default(Deadline(0))]
    limit: Deadline,
}
#[derive(Default, Reactor)]
#[reactor(resources=Limits)]
pub struct Timed(pub u32, pub u32, pub u32);
#[reactions]
impl Timed {
    #[reaction(startup)]
    #[deadline(limit, policy = Skip)]
    #[effect]
    fn skip_on_miss(&mut self) {
        self.2 += 1;
    }
    #[reaction(startup)]
    #[deadline(limit, late)]
    #[effect]
    fn body(&mut self) -> DirectOutcome {
        self.0 += 1;
        DirectOutcome::Unchanged
    }
    #[effect]
    fn late(&mut self) -> DirectOutcome {
        self.1 += 1;
        DirectOutcome::Committed
    }
}
