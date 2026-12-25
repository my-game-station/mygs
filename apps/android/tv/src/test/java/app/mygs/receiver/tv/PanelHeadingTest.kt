package app.mygs.receiver.tv

import app.mygs.core.panel.PageItem
import app.mygs.core.panel.PageSection
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class PanelHeadingTest {
 private fun item(kind:String,label:String,rows:Int=1)=PageItem("i",kind,label,null,null,null,null,null,null,null,false,null,
  org.json.JSONObject().put("rows",org.json.JSONArray(List(rows){org.json.JSONObject().put("label","Copy")})))
 private fun section(vararg items:PageItem)=PageSection("s","tab",null,"Installations",null,"1",items.toList())

 @Test fun aSectionOpeningOnAListKeepsOnlyTheListHeading()=
  assertNull(oneHeading(section(item("rows","Installed copies"),item("choice","Play from"))).title)

 @Test fun aSectionOpeningOnARowKeepsItsHeading(){
  assertEquals("Installations",oneHeading(section(item("choice","Play from"),item("rows","Installed copies"))).title)
  assertEquals("Installations",oneHeading(section(item("rows",""))).title)
  // An empty list draws nothing, so the section keeps its own heading.
  assertEquals("Installations",oneHeading(section(item("rows","Installed copies",rows=0))).title)
 }
}
