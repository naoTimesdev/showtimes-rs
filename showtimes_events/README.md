# events

Event storage and handling for Showtimes API

Every change made through the API is written to the `events` table, in the same transaction as the change itself.
Once that is committed, the event is also published to everyone in this process that listens for it, which is what
powers the GraphQL subscriptions.

## License

This crates has been licensed under the [MPL 2.0](https://github.com/naoTimesdev/showtimes-rs/blob/master/LICENSE-MPL) license. Anyone is free to use and redistribute this project and make sure to link back to the original project. More info: [Mozilla Public License 2.0](https://www.tldrlegal.com/license/mozilla-public-license-2-0-mpl-2)
