//! In-process publish and subscribe, used to tell the GraphQL subscriptions about new events.
//!
//! shortcut: only reaches subscribers of this process, use PostgreSQL `LISTEN`/`NOTIFY` once
//! more than one server runs.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::Stream;

type Senders<M> = Vec<UnboundedSender<M>>;
type Brokers = HashMap<TypeId, Box<dyn Any + Send>>;

static BROKERS: LazyLock<Mutex<Brokers>> = LazyLock::new(Default::default);

fn senders<M: Send + 'static>(brokers: &mut Brokers) -> &mut Senders<M> {
    brokers
        .entry(TypeId::of::<M>())
        .or_insert_with(|| Box::new(Senders::<M>::new()))
        .downcast_mut()
        .expect("the key is the type of the value")
}

fn lock() -> MutexGuard<'static, Brokers> {
    BROKERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Send a message to everyone listening for this type
pub(crate) fn publish<M: Clone + Send + 'static>(message: &M) {
    // This also forgets the subscribers that are gone
    senders::<M>(&mut lock()).retain(|sender| sender.unbounded_send(message.clone()).is_ok());
}

/// Listen for every message of this type, starting right now
pub(crate) fn subscribe<M: Clone + Send + 'static>() -> impl Stream<Item = M> + use<M> {
    let (sender, receiver) = unbounded();
    let mut brokers = lock();
    let senders = senders::<M>(&mut brokers);
    senders.retain(|sender| !sender.is_closed());
    senders.push(sender);
    receiver
}
