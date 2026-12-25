package app.mygs.core.stream

/** How an end is shown: a normal end in a neutral colour, a problem in warn or error. */
enum class EndTone { NEUTRAL, WARN, ERROR }

/**
 * Why a session ended: the code is the Rust `CloseReason` (kebab-case, in the connection_error and session_ended
 * events' end_reason) and the UI takes its line and tone from this table, never from the host's wording.
 */
object EndReason {
 val advice: Map<String, String> = mapOf(
  "game-ended" to "Game ended",
  "stream-failed" to "The host could not keep the stream going. Launch the game again, and lower the resolution or bitrate if it repeats.",
  "device-revoked" to "The host removed this device. Pair it again to connect.",
  "host-stopping" to "The host is shutting down. Start it again and reconnect.",
  "game-quit" to "Game ended",
  "closed-by-mygs" to "Closed from MyGS",
  "game-crashed" to "The game crashed",
  "game-killed" to "The game was stopped outside MyGS",
  "game-exited-with-error" to "The game quit with an error",
  "store-failed" to "The store stopped the game",
  "grace-expired" to "Closed after no device returned",
  "game-not-started" to "The game did not start",
  "game-exited-launcher-left" to "The game closed; its launcher stayed open",
  "no-video-packets" to "No picture reached this device. Check the network and the host firewall, or switch the video transport.",
  "no-keyframe" to "The picture never started. Reconnect, and lower the resolution or frame rate if it repeats.",
  "decoder-failed" to "This device could not decode the picture. Choose Auto codec or lower the resolution or frame rate.",
  "network-lost" to "The connection dropped. Move closer to the router or use a wired link, then reconnect.",
  "decoder-hung" to "The decoder on this device stopped responding. Reconnect, and choose another codec if it repeats.",
 )
 private val neutral = setOf("game-ended", "game-quit", "closed-by-mygs")
 private val warn = setOf("game-killed", "game-exited-with-error", "game-exited-launcher-left", "grace-expired", "host-stopping", "network-lost")
 /** The stream ended with no typed reason from the host: no line of its own, the player keeps the connection-lost line, or the step a start failed at. */
 const val CONNECTION_ENDED = "connection-ended"
 fun adviceFor(code: String?): String? = code?.let { advice[it] }
 /** The tone of a known code; an unknown or missing one is an error, as before. */
 fun toneFor(code: String?): EndTone = when (code) {
  in neutral -> EndTone.NEUTRAL
  in warn -> EndTone.WARN
  else -> EndTone.ERROR
 }
}
