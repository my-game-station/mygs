package app.mygs.core.library

/**
 * Hosts whose game the user closed from this device. Their games show as not running at once, while the host is still
 * closing them. A host's mark goes when the host itself lists nothing running, when it says the close failed
 * ([failed]), when a game starts ([clear]) or after [HOLD_MS], so what a host really runs always comes back.
 */
class ClosedGames(private val now:()->Long=System::currentTimeMillis) {
 private val until=HashMap<String,Long>()
 @Synchronized fun closed(hostId:String){until[hostId]=now()+HOLD_MS}
 @Synchronized fun failed(hostId:String){until.remove(hostId)}
 @Synchronized fun clear()=until.clear()
 /** A host's answer as it is shown: [games] itself (the same list) when nothing of it is held back. */
 @Synchronized fun shown(hostId:String,games:List<Game>):List<Game> {
  val end=until[hostId]?:return games
  if(now()>=end||games.none{it.running}){until.remove(hostId);return games}
  return notRunning(games)
 }
 companion object {
  /** Longer than a close with cloud saves takes; a host that still lists the game after it is believed. */
  const val HOLD_MS=60_000L
  fun notRunning(games:List<Game>)=games.map{if(it.running)it.copy(running=false) else it}
 }
}
