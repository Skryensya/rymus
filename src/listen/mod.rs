// Which song is playing around you, in layers:
//
//   domain          what listening is: a song, when to ask, the loudness meter, and what it needs from outside (ports)
//   application     the one use case: listen until the song is known, then find it in the catalogue
//   infrastructure  the ports made real: the microphone (ffmpeg), Shazam and YouTube Music
//
// The screen is outside: app/listen.rs starts it and render/listen.rs draws it. Dependencies point inwards: the domain
// knows nothing of the other two, and the application only knows the domain.
pub mod application;
pub mod domain;
pub mod infrastructure;
