import { createStore, useStore } from "@/lib/store"

const STORAGE_KEY = "zeroframe.expertAcknowledged"

function readStored() {
  try {
    return localStorage.getItem(STORAGE_KEY) === "1"
  } catch {
    return false
  }
}

/** Whether the Expert risk dialog was accepted; asked once per install. */
const acknowledged = createStore(readStored())

export function useExpertAcknowledged() {
  return useStore(acknowledged)
}

export function acknowledgeExpert() {
  acknowledged.set(true)
  try {
    localStorage.setItem(STORAGE_KEY, "1")
  } catch {
    // Storage can be unavailable; the answer still holds for this session.
  }
}
