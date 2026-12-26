package app.mygs.receiver.tv

import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import app.mygs.core.library.*
import app.mygs.ui.R
import app.mygs.ui.tr

/** How a tool choice draws: a tag checked when [ToolChoice.on], a switch that keeps the menu open, or Reset after a line. */
enum class ToolKind{ TAG, SWITCH, RESET }
/** One choice of a Games row tool's menu: [on] is in effect now; A sets [next]. */
data class ToolChoice(val label:String,val icon:Int,val on:Boolean,val next:Filters,val kind:ToolKind=ToolKind.TAG)

/** The Sort tool's menu: the TV's sorts, the one in effect checked. */
fun sortChoices(f:Filters)=TV_SORTS.map{ToolChoice(it.label,R.drawable.ic_arrow_up_down,f.sort==it,f.copy(sort=it))}

/** The Filter tool's toggles and Reset when the shelf differs from its defaults. */
fun filterChoices(f:Filters):List<ToolChoice> {
 fun status(s:Status,label:String,icon:Int)=ToolChoice(label,icon,f.status==s,f.copy(status=if(f.status==s)Status.ALL else s))
 val hidden=f.show==Show.HIDDEN
 return listOf(
  ToolChoice("Favorites",R.drawable.ic_heart,f.favorites,f.copy(favorites=!f.favorites)),
  status(Status.READY,"Ready to play",R.drawable.ic_gamepad_2),
  ToolChoice("Never played",R.drawable.ic_sparkles,f.neverPlayed,f.copy(neverPlayed=!f.neverPlayed)),
  status(Status.DOWNLOADING,"Downloading",R.drawable.ic_download),
  ToolChoice("Hidden",R.drawable.ic_eye_off,hidden,f.copy(show=if(hidden)Show.VISIBLE else Show.HIDDEN)),
  ToolChoice("Playable first",R.drawable.ic_arrow_up_narrow_wide,f.playableFirst,f.copy(playableFirst=!f.playableFirst),ToolKind.SWITCH),
 )+listOfNotNull(ToolChoice("Reset",R.drawable.ic_rotate_ccw,false,Filters(),ToolKind.RESET).takeIf{f!=Filters()})
}

/**
 * The games' row tools: Search over the games, Filter and Sort as menus grown out of
 * the tool. The Shelf's covers and Home's Games row share them; [onClosed] runs as a menu closes, before its choice.
 */
fun gamesTools(app:TvApp,onClosed:()->Unit)=listOf(
 searchTool(app,SearchScope.GAMES),
 RowTool(R.drawable.ic_sliders_horizontal,tr("Filter")){from->toolMenu(app,from,R.drawable.ic_sliders_horizontal,::filterChoices,onClosed)},
 RowTool(R.drawable.ic_arrow_up_down,tr("Sort")){from->toolMenu(app,from,R.drawable.ic_arrow_up_down,::sortChoices,onClosed)},
)

private fun toolMenu(app:TvApp,from:androidx.compose.ui.geometry.Rect,icon:Int,choices:(Filters)->List<ToolChoice>,onClosed:()->Unit){
 val nav=app.nav
 // Read as it draws: a switch flips in place while the menu stays open.
 nav.layer={AnchoredMenu(app,from,"tool:$icon",choices(nav.filterAsk?.next?:libraryFilters).map{c->
  val tag=c.kind==ToolKind.TAG
  MenuChoice(c.label,if(tag&&c.on)R.drawable.ic_check else c.icon,switch=if(c.kind==ToolKind.SWITCH)c.on else null,
   stays=c.kind==ToolKind.SWITCH,divider=c.kind==ToolKind.RESET,accent=c.kind==ToolKind.RESET){
   // The Shelf fades its games out, applies it with its first game selected, and fades them in (ShelfScreen).
   if(c.next!=(nav.filterAsk?.next?:libraryFilters))nav.filterAsk=FilterAsk(c.next)
  }
 },lift=FocusLook.PLAIN){nav.layer=null;onClosed()}}
}
