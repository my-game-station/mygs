package app.mygs.phone.controllers

import app.mygs.core.virtual.GyroMode
import app.mygs.core.virtual.GyroSetting
import app.mygs.core.virtual.Kind
import app.mygs.core.virtual.Template
import app.mygs.core.virtual.defaults
import app.mygs.core.virtual.newController
import org.junit.Assert.*
import org.junit.Test

class VirtualListTest {
 @Test fun a_tile_line_says_default_then_its_game_then_what_sets_it_apart() {
  val xbox=newController(Template.XBOX,"Mine")
  assertEquals("Default",virtualLine(defaults()[0],ready=true,games=listOf("Hades")))
  assertEquals("Hades",virtualLine(xbox,false,listOf("Hades")))
  assertEquals("Celeste +1",virtualLine(xbox,false,listOf("Hades","Celeste")))
  assertEquals("Motion only",virtualLine(newController(Template.MOTION,"M"),false,emptyList()))
  assertEquals("Gyro mouse",virtualLine(xbox.copy(gyro=GyroSetting(GyroMode.MOUSE)),false,emptyList()))
  assertEquals("${xbox.controls.size} controls",virtualLine(xbox,false,emptyList()))
  assertEquals("1 control",virtualLine(xbox.copy(controls=xbox.controls.take(1)),false,emptyList()))
 }

 @Test fun names_are_trimmed_capped_and_never_empty() {
  assertEquals("Astro Bot",controllerName("  Astro Bot \n"))
  assertNull(controllerName("   "))
  assertNull(controllerName(""))
  assertEquals(NAME_MAX,controllerName("x".repeat(60))!!.length)
  assertEquals("ab",controllerName("a\u0007b"))
 }

 @Test fun a_tag_says_the_kind() {
  assertEquals("Keyboard",kindTag(Kind.KEYBOARD_MOUSE));assertEquals("PS5",kindTag(Kind.PS5))
 }
}
