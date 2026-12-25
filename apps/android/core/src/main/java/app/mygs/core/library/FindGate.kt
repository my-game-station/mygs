package app.mygs.core.library

/**
 * One search per host at a time, at most one a minute unless forced. A search turned away
 * because another is running leaves the minute alone, so a network change clearing it starts
 * a search on the new network as soon as the old one ends.
 */
internal class FindGate(private val now:()->Long=System::nanoTime) {
 private val last=mutableMapOf<String,Long>()
 private val running=mutableSetOf<String>()
 @Synchronized fun begin(id:String,force:Boolean=false):Boolean {
  val t=now()
  if(!force&&last[id]?.let{t-it<MINUTE_NS}==true)return false
  if(!running.add(id))return false
  last[id]=t
  return true
 }
 @Synchronized fun end(id:String){running.remove(id)}
 @Synchronized fun clear(){last.clear()}
 companion object { const val MINUTE_NS=60_000_000_000L }
}
