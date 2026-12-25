package app.mygs.core.stream

import app.mygs.receiver.Stall
import app.mygs.receiver.StreamEnded
import app.mygs.receiver.StreamStalled
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class EndReasonTest {
 // Mirrors mss/transport CloseReason::ALL; the Rust side tests the same ids.
 private val codes = listOf("game-ended", "stream-failed", "device-revoked", "host-stopping", "game-quit", "closed-by-mygs",
  "game-crashed", "game-killed", "game-exited-with-error", "store-failed", "grace-expired", "game-not-started", "game-exited-launcher-left",
  "no-video-packets", "no-keyframe", "decoder-failed", "network-lost", "decoder-hung")

 @Test fun everyCodeHasOneLine() {
  assertEquals(codes.toSet(), EndReason.advice.keys)
  codes.forEach { val line = EndReason.adviceFor(it)!!; assertFalse(it, line.isBlank() || '—' in line) }
 }
 @Test fun aNormalEndIsNeutralAndOnlyAProblemIsWarnOrError() {
  listOf("game-ended", "game-quit", "closed-by-mygs").forEach { assertEquals(it, EndTone.NEUTRAL, EndReason.toneFor(it)) }
  listOf("game-killed", "game-exited-with-error", "game-exited-launcher-left", "grace-expired", "host-stopping", "network-lost").forEach { assertEquals(it, EndTone.WARN, EndReason.toneFor(it)) }
  listOf("game-crashed", "store-failed", "game-not-started", "stream-failed", "device-revoked", "no-video-packets", "no-keyframe", "decoder-failed", "decoder-hung").forEach { assertEquals(it, EndTone.ERROR, EndReason.toneFor(it)) }
  // A code from a later host, or none, keeps today's error look.
  assertEquals(EndTone.ERROR, EndReason.toneFor("later-reason"))
  assertEquals(EndTone.ERROR, EndReason.toneFor(null))
 }
 @Test fun everyReasonTheReceiverDetectsHasAdvice() {
  // The watchdog's two stalls, the decoder that gave up and the one that hung; network-lost comes from the native bridge.
  assertEquals(listOf("no-video-packets","no-keyframe"),Stall.entries.map{StreamStalled(it).reason})
  (Stall.entries.map{it.reason}+StreamEnded.DECODER_FAILED+StreamEnded.DECODER_HUNG).forEach{assertNotNull(it,EndReason.adviceFor(it))}
 }
 @Test fun connectionEndedHasNoLineOfItsOwnAndTheOldTone() {
  // The player keeps the connection-lost words for it; the tone is the old untyped error.
  assertNull(EndReason.adviceFor(EndReason.CONNECTION_ENDED))
  assertEquals(EndTone.ERROR, EndReason.toneFor(EndReason.CONNECTION_ENDED))
 }
 @Test fun anUnknownCodeHasNoAdvice() { assertNull(EndReason.adviceFor("later-reason")); assertNull(EndReason.adviceFor(null)) }
}
