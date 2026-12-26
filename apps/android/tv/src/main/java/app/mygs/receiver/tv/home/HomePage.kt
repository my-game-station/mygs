package app.mygs.receiver.tv

import androidx.compose.foundation.lazy.LazyListState

/**
 * MyGS Launcher's Home rows' memory, kept in [TvNav] so it outlives Home's composition (another tab, a game): each row's
 * scroll, the focused index per row for B, and the tile last focused in each row. The Games row keeps its own in
 * [TvNav.libraryShelf] and [TvNav.shelfKey].
 */
class HomeMemory {
 val inputs=LazyListState()
 val apps=LazyListState()
 /** The focused index in Inputs (0) and Apps (1), for B ([homeBack]). */
 val at=IntArray(2)
 /** The tile Home last had focus on, by its id ("app:pkg" or "input:id"). */
 var last:String?=null
 var lastApp:String?=null
 var lastInput:String?=null
 /** Home's Home key: every row back to its start. */
 fun reset(){at[0]=0;at[1]=0;last=null;lastApp=null;lastInput=null}
}

/**
 * Where Home's column stands (its translation) with [row] focused. [tops] holds each row's top and height in the
 * column; [viewport] is Home's height and [gamesBody] how far the Games row's content (the Shelf) sits below its title.
 * - Games: the Shelf's own top at Home's top, so it lays out as it always has, under the tab bar.
 * Apps and Inputs are centred even as rows appear below them.
 * Null until the row is measured.
 */
fun homeShift(row:HomeRow,tops:Map<HomeRow,Pair<Float,Float>>,viewport:Float,gamesBody:Float):Float?{
 val (top,height)=tops[row]?:return null
 if(row==HomeRow.GAMES)return -(top+gamesBody)
 return viewport/2-(top+height/2)
}

/** The Apps row hands Down to its next row when its tools and Move mode are closed. */
fun appsDownToGames(moving:String?,tools:Boolean)=moving==null&&!tools

/** The tile a row takes focus on when Home moves to it from elsewhere (Up from Games, B): the last one, else the first. */
fun rowEntry(last:String?,shown:List<String>)=last?.takeIf{it in shown}?:shown.firstOrNull()

/** Start on Games takes the first focus once its covers can be selected, unless the player has already moved. */
internal fun startOnGames(startOn:String,appsFocused:Boolean,gamesReady:Boolean,interacted:Boolean)=
 startOn=="games"&&appsFocused&&gamesReady&&!interacted
