//! In whose name something is done, known to everything that runs on the same task.

/// Whoever asks for something. A token that belongs to no account has no email address.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub email: Option<String>,
    pub admin: bool,
}

tokio::task_local! {
    static PERSON: Person;
}

/// Does something in the name of a person.
pub async fn acting<T>(person: Person, work: impl Future<Output = T>) -> T {
    PERSON.scope(person, work).await
}

/// None for what the server does by itself.
pub fn person() -> Option<Person> {
    PERSON.try_with(Clone::clone).ok()
}
