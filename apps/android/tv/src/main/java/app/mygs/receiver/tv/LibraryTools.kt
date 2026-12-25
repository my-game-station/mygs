package app.mygs.receiver.tv

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.withFrameNanos
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.ui.R
import app.mygs.ui.tr

/**
 * Search: A opens a field in its place with the TV's keyboard, the search so far selected (typing replaces it, Delete
 * clears it, Left and Right edit it). The Library narrows by name as it is typed ([search]). B, or the keyboard's
 * Search key, closes the field and keeps the search in effect, shown on the button.
 */
@Composable
internal fun LibrarySearch(app:TvApp){
 val nav=app.nav
 val me=remember{FocusRequester()};val field=remember{FocusRequester()}
 var open by remember{mutableStateOf(false)}
 val ink=if(libraryQuery.isEmpty()&&!open)Tv.Muted else Tv.Foreground
 fun close(){open=false;runCatching{me.requestFocus()}}
 Row(Modifier.focusRequester(me).tool(app,me){nav.home(Tab.LIBRARY);open=true}.widthIn(max=200.dp),
  verticalAlignment=Alignment.CenterVertically,horizontalArrangement=Arrangement.spacedBy(8.dp)){
  Image(painterResource(R.drawable.ic_search),null,Modifier.size(14.dp),colorFilter=ColorFilter.tint(ink))
  if(!open)Txt(libraryQuery.ifEmpty{"Search"},Tv.Caption.copy(color=ink,fontWeight=FontWeight.SemiBold))
  else{
   var value by remember{mutableStateOf(TextFieldValue(libraryQuery,TextRange(0,libraryQuery.length)))}
   val had=remember{booleanArrayOf(false)}
   // B closes the field before the screen's own Back answers ([TvNav.closeSearch]).
   DisposableEffect(Unit){val hook={close()};nav.closeSearch=hook;onDispose{if(nav.closeSearch===hook)nav.closeSearch=null}}
   LaunchedEffect(Unit){withFrameNanos{};runCatching{field.requestFocus()}}
   BasicTextField(value,{value=it;if(it.text!=libraryQuery){libraryQuery=it.text;nav.libraryGrid.requestScrollToItem(0)}},
    // Focus moved off the field (Down to the games): it closes, the search stays.
    Modifier.width(140.dp).focusRequester(field).onFocusChanged{if(had[0]&&!it.isFocused)open=false;had[0]=it.isFocused},
    singleLine=true,textStyle=Tv.Caption.copy(color=Tv.Foreground,fontWeight=FontWeight.SemiBold),cursorBrush=SolidColor(Tv.Accent),
    keyboardOptions=KeyboardOptions(imeAction=ImeAction.Search),keyboardActions=KeyboardActions(onSearch={close()}))
  }
 }
}

/** A tool's pill in the bar: focused, it counts as the bar's ([TvNav.inTabs]), so the Library's own items leave focus here; the notifications give focus back to [me]. */
@Composable
private fun Modifier.tool(app:TvApp,me:FocusRequester,onClick:()->Unit)=onFocusChanged{if(it.isFocused){app.nav.inTabs=true;app.nav.lastFocused=me}}
 .tvFocus(onClick,radius=Tv.ControlRadius,grow=0.08f).clip(androidx.compose.foundation.shape.RoundedCornerShape(Tv.ControlRadius)).background(Tv.Raised.copy(alpha=0.9f)).height(28.dp).padding(horizontal=12.dp)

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
 * MyGS Launcher's Games row tools: Search over the games, Filter and Sort as menus grown out of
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
