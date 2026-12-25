package app.mygs.core.library

/** A host's one status line on the TV and the phone: the game it plays, its ready games, or why it cannot play. */
fun hostLine(v:HostView):String {
 val playing=v.games.firstOrNull{it.isPlaying}
 return when {
  v.status==HostStatus.REMOVED->"Not in the group"
  playing!=null->"Playing ${playing.name}"
  v.status==HostStatus.ONLINE->"${v.games.count{it.ready&&!it.demoOrTest}} games ready"
  v.status==HostStatus.OFFLINE->"Offline"
  else->"Checking"
 }
}
