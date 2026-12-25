package app.mygs.core.library

/** The route that clears [game]'s New mark on its host; null when it has none or outside MyGS Launcher ([launcher]). */
fun seenPath(game:Game,launcher:Boolean):String?=if(launcher&&game.isNew)"/mygs/v1/games/${game.id}/seen" else null

/**
 * Games whose New mark the owner cleared on this device. They show without it at once, also in answers the host gave
 * before it heard of it; a game's entry goes when its host's own answer no longer marks it.
 */
class SeenGames {
 private val seen=HashSet<String>()
 @Synchronized fun seen(hostId:String,id:String){seen.add("$hostId/$id")}
 /** The host did not take the seen request: its mark shows again from its next answer. */
 @Synchronized fun failed(hostId:String,id:String){seen.remove("$hostId/$id")}
 /** A host's answer as it is shown: [games] itself (the same list) when no mark is held back. */
 @Synchronized fun shown(hostId:String,games:List<Game>):List<Game>{
  if(seen.isEmpty())return games
  var changed=false
  val out=games.map{g->
   val k="$hostId/${g.id}"
   when{
    k !in seen->g
    g.isNew->{changed=true;g.copy(isNew=false)}
    else->{seen.remove(k);g}
   }
  }
  return if(changed)out else games
 }
}
