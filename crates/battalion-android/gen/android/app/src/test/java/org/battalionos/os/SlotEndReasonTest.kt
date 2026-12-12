package org.battalionos.os

import org.junit.Assert.assertEquals
import org.junit.Test

// PHONE-TASKS-1: a slot whose task left Recents was swiped away (closed); one whose task is still there was ended by Android.
class SlotEndReasonTest {
  private val slot1 = "org.battalionos.os.AppSlot1"

  @Test
  fun taskGoneFromRecentsIsRemoved() {
    assertEquals("removed", slotEndReason(slot1, listOf("org.battalionos.os.MainActivity", "org.battalionos.os.AppSlot0")))
    assertEquals("removed", slotEndReason(slot1, emptyList()))
  }

  @Test
  fun taskStillInRecentsIsEnded() {
    assertEquals("ended", slotEndReason(slot1, listOf("org.battalionos.os.MainActivity", slot1)))
  }

  @Test
  fun androidNotSayingKeepsTheOldEnded() {
    assertEquals("ended", slotEndReason(slot1, null))
  }
}
