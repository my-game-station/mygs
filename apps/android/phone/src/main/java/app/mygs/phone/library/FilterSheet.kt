package app.mygs.phone.library

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import app.mygs.ui.BasicText
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.unit.dp
import app.mygs.core.library.*
import app.mygs.core.settings.Choice
import app.mygs.phone.PanelSheet
import app.mygs.phone.EntryFocus
import app.mygs.phone.sheetScroll
import app.mygs.phone.Phone
import app.mygs.phone.PhoneApp
import app.mygs.ui.MygsColors
import app.mygs.ui.ChoiceRow
import app.mygs.ui.Cue
import app.mygs.ui.SettingRow
import app.mygs.ui.SettingSection
import app.mygs.ui.ToggleRow
import app.mygs.phone.SheetTitle

private val SHEET_WIDTH=320.dp

/**
 * Filter & sort in a side panel over the Library: Sort by, then Favorites, Source, Demos and test versions and Show hidden games. A choice steps with Left and Right and opens its
 * list with A or a tap. A tap outside, B or Back closes
 * it; B and Back close an open list first ([app.mygs.phone.PhoneNav.menuClose]).
 */
@Composable
fun FilterSheet(app:PhoneApp,f:Filters,titles:List<Title>,count:Int){
 if(!app.filterOpen)return
 // A changed list starts at its top. Not in an effect: coming back from a game keeps the place.
 fun set(next:Filters){if(next==f)return;libraryFilters=next;app.libraryGrid.requestScrollToItem(0);app.libraryRow.requestScrollToItem(0)}
 val first=remember{FocusRequester()}
 EntryFocus(first,sheet=true,always=true)
 PanelSheet({app.filterOpen=false},SHEET_WIDTH,"Filter & sort"){
  Column(Modifier.fillMaxSize().sheetScroll(rememberScrollState()).padding(12.dp),verticalArrangement=Arrangement.spacedBy(4.dp)){
   SheetTitle("Filter & sort",Modifier.padding(start=4.dp,bottom=4.dp))
   SettingSection("Sort")
   ChoiceRow("Sort by",Sort.entries.map{Choice(it,it.label)},f.sort,{set(f.copy(sort=it))},Modifier.focusRequester(first))
   SettingSection("Show",modifier=Modifier.padding(top=6.dp))
   ToggleRow("Favorites",f.favorites,{set(f.copy(favorites=it))})
   ChoiceRow("Source",listOf(Choice("","All sources"))+sourcesOf(titles).map{Choice(it,sourceName(it))},f.source,{set(f.copy(source=it))})
   ToggleRow("Demos and test versions",f.extras,{set(f.copy(extras=it))})
   ToggleRow("Show hidden games",f.hiddenShown,{set(f.withHidden(it))})
   Spacer(Modifier.height(4.dp))
   SettingRow(if(count==1)"1 game" else "$count games",onClick={set(Filters())},cue=Cue.CONFIRM){BasicText("Reset",style=Phone.Row.copy(color=MygsColors.Accent))}
  }
 }
}
