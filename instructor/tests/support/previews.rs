use instructor_ai::{Error, PartialEvent, PartialModel};

#[track_caller]
pub fn preview<T: PartialModel>(
    events: &mut impl Iterator<Item = Result<PartialEvent<T>, Error>>,
) -> T::Partial {
    match events.next().unwrap().unwrap() {
        PartialEvent::Partial(value) => value,
        _ => panic!("expected preview"),
    }
}

#[track_caller]
pub fn complete<T: PartialModel>(
    events: &mut impl Iterator<Item = Result<PartialEvent<T>, Error>>,
) -> T {
    match events.next().unwrap().unwrap() {
        PartialEvent::Complete(value) => value,
        _ => panic!("expected completion"),
    }
}
