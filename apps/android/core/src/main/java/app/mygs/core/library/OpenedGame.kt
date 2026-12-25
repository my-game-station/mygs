package app.mygs.core.library

/** The route that tells a game's host its page was opened (POST), so it gets the game ready ahead of Play, or left (DELETE). */
internal fun openedPath(game:Game)="/mygs/v1/games/${game.id}/opened"

/**
 * Which copies one open game page has told their hosts about: each once while it stays open, however often it is drawn, the
 * phone is turned or the host is lost and found. Another copy shown on the page is told once too.
 */
class OpenedGame {
 private val told=LinkedHashMap<String,Game>()
 /** Whether [game]'s host is to hear now that its page is open; only for a game it has installed. */
 fun open(game:Game,online:Boolean)=game.installed&&online&&told.putIfAbsent("${game.hostId}/${game.id}",game)==null
 /** The page closed: the copies whose hosts are to hear it, those that heard it open. Another opening tells them anew. */
 fun left():List<Game> =told.values.toList().also{told.clear()}
}
