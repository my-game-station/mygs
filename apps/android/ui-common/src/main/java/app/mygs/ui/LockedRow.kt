package app.mygs.ui

import androidx.compose.foundation.layout.widthIn
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier

/** A served row this device may not change or does not know: [line] muted in place of a value, no tap, no chevron. It still takes focus, so D-pad order stays as served. */
@Composable
fun LockedRow(label:String,line:String,modifier:Modifier=Modifier){
 val z=LocalControls.current.sizes
 SettingRow(label,modifier){CText(line,z.row.copy(color=MygsColors.Muted),Modifier.widthIn(max=z.linkMax))}
}
