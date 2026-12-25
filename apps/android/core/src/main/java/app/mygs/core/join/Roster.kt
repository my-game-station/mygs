package app.mygs.core.join

import org.json.JSONObject

data class RosterPlayer(val player: Int, val family: String?, val device: String?, val yours: Boolean, val host: Boolean)

/** `GET /mygs/v1/controller-session` (host/src/host_daemon/controller_roster.rs): the game a host runs now, if any. */
data class Roster(
 val running: Boolean, val instance: String? = null, val game: String? = null, val host: String? = null,
 val screen: String? = null, val screenYours: Boolean = false, val joined: Boolean = false, val players: List<RosterPlayer> = emptyList(),
 /** The roster's revision, which a swap names. */
 val revision: Long? = null,
 /** Played on the host's own screen: the host is the device it plays on. */
 val local: Boolean = false,
) {
 /** A game runs and this phone does not show it (a stream's controllers come with the stream). */
 val joinable get() = running && instance != null && !screenYours
}

private fun JSONObject.text(key: String) = optString(key).takeIf { has(key) && !isNull(key) && it.isNotEmpty() }

/** Null for a reply that is neither idle nor a running game with its instance. */
fun parseRoster(json: JSONObject): Roster? = when (json.optString("state")) {
 "idle" -> Roster(running = false)
 "running" -> json.text("instance")?.takeIf { it.length <= 128 }?.let { instance ->
  val list = json.optJSONArray("players")
  val players = (0 until minOf(list?.length() ?: 0, 4)).mapNotNull { i ->
   list!!.optJSONObject(i)?.let { RosterPlayer(it.optInt("player"), it.text("family"), it.text("device"), it.optBoolean("yours"), it.optBoolean("host")) }
  }
  Roster(true, instance, json.text("game"), json.text("host"), json.text("screen"), json.optBoolean("screen_yours"), json.optBoolean("joined"), players, json.optLong("roster").takeIf { json.has("roster") && !json.isNull("roster") }, json.optBoolean("local"))
 }
 else -> null
}

/** A join's refusal or failure code (host/src/controller_attachments.rs `Refusal`, the native attach codes) in plain words. */
fun joinWords(code: String): String = when (code) {
 "hosting_off" -> "Hosting is off on the host"
 "no_game", "stale_session" -> "The game is no longer running"
 "busy" -> "This phone already plays in this game"
 "screen" -> "This phone shows the game; play from the stream"
 "untrusted", "revoked" -> "The host no longer trusts this phone"
 "unsupported" -> "The host cannot take controllers from this phone"
 "host_lost" -> "The connection to the host was lost"
 else -> "The host refused the controller"
}
