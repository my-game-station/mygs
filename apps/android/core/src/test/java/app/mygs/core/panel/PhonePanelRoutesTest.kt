package app.mygs.core.panel

import org.junit.Assert.assertEquals
import org.junit.Test

class PhonePanelRoutesTest {
    @Test
    fun thePanelThePhoneUsesCallsOnlyProtocol2Routes() {
        val game = "a".repeat(64)
        val target = PageTarget.game("h", game)
        val paths = mutableListOf<String>()
        val page = """{"revision":"p1","game":"$game","sections":[
          {"id":"kytyps5.settings","surface":"panel","tab":"source","revision":"s1","items":[
            {"id":"vsync","kind":"switch","label":"Sync","scope":"game_on_device","value":true,"from":"game_on_device"}]},
          {"id":"kytyps5.cheats","surface":"panel","tab":"source","revision":"c1","items":[
            {"id":"cheats","kind":"toggle_list","label":"Cheats","scope":"game","value":[],"entries":[{"id":"0","label":"Health"}]},
            {"id":"cheats.fetch","kind":"button","label":"Fetch cheats","remote":true}]}]}"""
        val data = GamePanelData({ _, m, p, _, _ ->
            paths += "$m $p"
            PanelReply(200, if (p.endsWith("/actions/cheats.fetch")) """{"page":$page}""" else page)
        }, { it() }, { it() }, {}, {})
        data.load(target, online = true)
        data.edit(target, "kytyps5.cheats", "cheats", listOf("0"))
        resetItems(data.page!!.sectionsFor("panel")).forEach { (s, i) -> data.edit(target, s, i, null) }
        data.press(target, "kytyps5.cheats", "cheats.fetch") {}
        assertEquals(listOf(
            "GET /mygs/v1/games/$game/page",
            "PUT /mygs/v1/games/$game/values",
            "PUT /mygs/v1/games/$game/values",
            "POST /mygs/v1/games/$game/actions/cheats.fetch",
        ), paths)
    }
}
