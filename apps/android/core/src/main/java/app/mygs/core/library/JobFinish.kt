package app.mygs.core.library

/** A finish that can change the games: a completed job, or an uninstall that ended at all (desktop notices.ts `jobDone`). */
fun jobDone(job:GameJob)=job.state=="completed"||(job.kind=="uninstall"&&job.isFinished())

/**
 * The finished jobs of each host's job reads that were not seen finished before, so a job that finishes later reloads
 * its host's library once and is announced once. Jobs already finished at a host's first read stay quiet,
 * unless [fresh]'s `askedHere` says this device asked for them.
 */
class JobFinishes {
 private val read=HashSet<String>()
 private val handled=HashMap<String,MutableSet<String>>()
 @Synchronized fun fresh(hostId:String,jobs:List<GameJob>,askedHere:(GameJob)->Boolean):List<GameJob> {
  val done=handled.getOrPut(hostId){HashSet()}
  val first=read.add(hostId)
  return jobs.filter{it.id.isNotEmpty()&&jobDone(it)&&done.add(it.id)}.filter{!first||askedHere(it)}
 }
}

/** The one notice a finished uninstall gets: "<game> uninstalled", "<game>: Already uninstalled" or "Couldn't uninstall <game>: <reason>". */
fun finishNotice(job:GameJob):String? {
 if(job.kind!="uninstall")return null
 val game=job.title?.trim().orEmpty()
 return when {
  job.state=="completed"->"${game.ifEmpty{"Game"}} uninstalled"
  job.alreadyUninstalled()->"${game.ifEmpty{"Game"}}: Already uninstalled"
  job.state=="failed"->{
   val head="$UNINSTALL_FAILED $game".trim()
   val reason=uninstallFailureText(job.lastErrorCode,job.store)
   if(reason==UNINSTALL_FAILED)head else "$head: $reason"
  }
  else->null
 }
}
