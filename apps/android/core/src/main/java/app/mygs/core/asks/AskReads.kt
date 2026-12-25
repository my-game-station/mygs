package app.mygs.core.asks

/**
 * When a device in front reads its hosts' questions and notifications. The app calls [front] as it comes to the front,
 * then [tick] every [EVERY_MS] while it stays there. A round is one request for each host: its notifications, which
 * name its open questions; the questions themselves are read only when they changed. During play nothing is read.
 */
class AskReads(private val asks:AskCenter,private val notices:HostNotices,private val playing:()->Boolean){
 fun front(){if(playing())return;asks.refresh();notices.refresh()}
 fun tick(){if(playing())return asks.show();asks.tick();notices.refresh()}
 companion object{const val EVERY_MS=10_000L}
}
