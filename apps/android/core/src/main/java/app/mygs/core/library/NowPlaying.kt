package app.mygs.core.library

import org.json.JSONObject

/**
 * One game playing in the group (`GET /mygs/v1/now-playing`): the game [gameId] on host [hostId], shown on the device
 * named [device]. [yours] when that device is this one. [starting] until its stream runs.
 */
data class NowPlaying(val hostId:String,val gameId:String,val device:String,val deviceId:String,val yours:Boolean,val starting:Boolean)

/** The whole group's table; a damaged entry is skipped, an entry without a device name is not shown. */
fun parseNowPlaying(body:String):List<NowPlaying> {
 val list=JSONObject(body).getJSONArray("playing")
 return (0 until minOf(list.length(),64)).mapNotNull{i->runCatching{
  val e=list.getJSONObject(i)
  NowPlaying(e.getString("hostId"),e.getString("gameId"),e.getString("device").ifEmpty{null}!!,e.optString("deviceId"),
   e.optBoolean("yours"),e.optString("state")=="starting")
 }.getOrNull()}
}

/**
 * Each game with its entry of [table]; null [table] (not read yet, or no host serves it) leaves the host's own
 * running flags in charge. An equal list keeps its instance, so a table that changes nothing redraws nothing.
 */
fun withNowPlaying(games:List<Game>,table:List<NowPlaying>?):List<Game> {
 if(table==null&&games.none{it.nowKnown})return games
 val byGame=table?.associateBy{it.hostId to it.gameId}
 val next=games.map{g->
  val now=byGame?.get(g.hostId to g.id)
  if(g.now==now&&g.nowKnown==(table!=null))g else g.copy(now=now,nowKnown=table!=null)
 }
 return if(next.indices.all{next[it]===games[it]})games else next
}

/** The host the now-playing loop asks: the one it asked last while it is still online, else the first online one that serves it. */
fun nowPlayingHost(online:List<String>,last:String?,refused:Set<String>):String? =
 last?.takeIf{it in online&&it !in refused}?:online.firstOrNull{it !in refused}

/** A host older than the route answers 400 (an unknown feature request); 403, 404 and 405 mean it will not serve it either. */
fun refusesNowPlaying(status:Int)=status==400||status==403||status==404||status==405
