package app.mygs.receiver.tv

import android.view.KeyEvent
import androidx.compose.runtime.Immutable
import app.mygs.core.asks.HostAsk
import app.mygs.core.asks.JoinAsk

/**
 * One line of the open notifications: a notification, or a group of an app's or a host's
 * notifications that Select opens in place. Needs-you items stand alone, first.
 */
@Immutable
sealed interface NoticeRow{
 val key:String
 /** One notification; [group] is the open group it is listed under, or null. */
 data class One(val n:Notice,val group:String?=null):NoticeRow{override val key:String get()=n.key}
 /** A host's open question, answered on its card. */
 data class Ask(val ask:HostAsk):NoticeRow{override val key:String get()="ask:${ask.key}"}
 /** The group's join request. */
 data class Join(val ask:JoinAsk):NoticeRow{override val key:String get()="join:${ask.request}"}
 /** Two or more from one app or host, newest first; [open] lists them as their own rows after this one. */
 data class Group(override val key:String,val from:String,val items:List<Notice>,val open:Boolean):NoticeRow
}

/** Which group a notification joins: its host, else its app, else its source's name. */
internal fun noticeGroupKey(n:Notice)="group:"+(n.hostId?.let{"host:$it"}?:n.pkg?.let{"app:$it"}?:n.from)

/** [shown] ([shownNotices]: needs-you first, then newest) as rows: what waits for an answer ([join], [asks] newest first), needs-you alone, then groups by their newest item. */
internal fun noticeRows(shown:List<Notice>,open:Set<String>,join:JoinAsk?=null,asks:List<HostAsk> = emptyList()):List<NoticeRow>{
 val out=ArrayList<NoticeRow>(shown.size+asks.size+4)
 join?.let{out+=NoticeRow.Join(it)};asks.mapTo(out){NoticeRow.Ask(it)}
 val groups=LinkedHashMap<String,MutableList<Notice>>()
 for(n in shown)if(n.needsYou)out+=NoticeRow.One(n) else groups.getOrPut(noticeGroupKey(n)){ArrayList()}+=n
 for((k,items) in groups){
  if(items.size==1){out+=NoticeRow.One(items[0]);continue}
  val isOpen=k in open
  out+=NoticeRow.Group(k,items[0].from,items,isOpen)
  if(isOpen)items.mapTo(out){NoticeRow.One(it,k)}
 }
 return out
}

/** A needs-you item clears only when it is answered: no Dismiss, and Clear all leaves it. */
internal fun clearable(n:Notice)=!n.needsYou
/** What Dismiss on [row] clears: the notification, or a group's whole list. */
internal fun dismissedBy(row:NoticeRow)=when(row){is NoticeRow.One->listOf(row.n).filter(::clearable);is NoticeRow.Group->row.items.filter(::clearable);is NoticeRow.Ask,is NoticeRow.Join->emptyList()}
/** What Clear all clears. */
internal fun clearAllOf(shown:List<Notice>)=shown.filter(::clearable)

/** The row focus moves to when the rows keyed [gone] leave, from [at]: the next one left, else the one before, else none. */
internal fun focusAfter(rows:List<NoticeRow>,gone:Set<String>,at:String):String?{
 val i=rows.indexOfFirst{it.key==at}
 if(i<0)return rows.firstOrNull{it.key !in gone}?.key
 return (rows.subList(i+1,rows.size).firstOrNull{it.key !in gone}?:rows.subList(0,i).lastOrNull{it.key !in gone})?.key
}
/** A two-item group becomes a standalone card; keep focus with it even if another app is next. */
internal fun focusAfterDismiss(before:List<NoticeRow>,after:List<NoticeRow>,row:NoticeRow):String?{
 val group=(row as? NoticeRow.One)?.group
 val remaining=after.mapTo(HashSet()){it.key}
 if(group!=null&&group !in remaining){
  before.firstOrNull{it is NoticeRow.One&&it.group==group&&it.key in remaining}?.let{return it.key}
 }
 return focusAfter(before,before.mapNotNullTo(HashSet()){it.key.takeUnless(remaining::contains)},row.key)
  ?:after.firstOrNull()?.key
}

/** Where focus goes when the rows change under it, from the row [at] that had it: it stays, or the next row takes it. Null: the first. */
internal fun focusHeir(before:List<NoticeRow>,after:List<NoticeRow>,at:String?):String?{
 val row=before.firstOrNull{it.key==at}?:return null
 return if(after.any{it.key==at})at else focusAfterDismiss(before,after,row)
}

/** What a key does in the open notifications. */
internal enum class NoticeStep{STAY,TO_DISMISS,TO_CARD,COLLAPSE,CLOSE,CLEAR_ALL}

/**
 * The remote's model, one for every input: Up and Down move between cards (left to focus search), Select runs the
 * card's action (its click), Right or Menu (X on a controller) moves onto the card's Dismiss and Left or Menu back, Y
 * clears all, Select on a controller closes. Null: not ours.
 */
internal fun noticeStep(keyCode:Int,onDismiss:Boolean,canDismiss:Boolean):NoticeStep?=when(keyCode){
 KeyEvent.KEYCODE_DPAD_RIGHT->if(!onDismiss&&canDismiss)NoticeStep.TO_DISMISS else NoticeStep.STAY
 KeyEvent.KEYCODE_DPAD_LEFT->if(onDismiss)NoticeStep.TO_CARD else NoticeStep.STAY
 KeyEvent.KEYCODE_BUTTON_X->if(onDismiss)NoticeStep.TO_CARD else if(canDismiss)NoticeStep.TO_DISMISS else NoticeStep.STAY
 KeyEvent.KEYCODE_BUTTON_Y->NoticeStep.CLEAR_ALL
 KeyEvent.KEYCODE_BUTTON_SELECT->NoticeStep.CLOSE
 else->null
}

/** Back (B, Escape) closes one layer: the card's Dismiss, then an open group, then the notifications. */
internal fun noticeBack(onDismiss:Boolean,inOpenGroup:Boolean)=when{
 onDismiss->NoticeStep.TO_CARD
 inOpenGroup->NoticeStep.COLLAPSE
 else->NoticeStep.CLOSE
}

/** How long a banner stays: events 6 s, needs-you items 10 s (docs/design.md section 6). */
internal fun bannerMs(n:Notice)=if(n.needsYou)10_000L else 6_000L
