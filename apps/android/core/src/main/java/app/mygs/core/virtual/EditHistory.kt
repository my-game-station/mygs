package app.mygs.core.virtual

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** The layout editor's changes, newest last, for Undo. [current] is observable state. */
class EditHistory(start:VirtualController){
 private val steps=ArrayList<VirtualController>().apply{add(start)}
 private var group:Any?=null
 var current by mutableStateOf(start);private set
 var canUndo by mutableStateOf(false);private set

 /** One change; consecutive changes of the same non-null [group] (a slider's drag) undo as one. A change that changes nothing is no step. */
 fun apply(group:Any?=null,change:(VirtualController)->VirtualController){
  val next=change(current)
  if(next==current)return
  if(group!=null&&group==this.group&&steps.size>1)steps[steps.lastIndex]=next else steps+=next
  this.group=group;current=next;canUndo=steps.size>1
 }

 /** A slider let go: its next change is a new step. */
 fun endGroup(){group=null}

 fun undo(){
  if(steps.size>1)steps.removeAt(steps.lastIndex)
  group=null;current=steps.last();canUndo=steps.size>1
 }
}
