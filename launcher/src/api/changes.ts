// «Предложить изменение» and «Отозвать»: an offer of the working folder of
// a game. Main shows the native window with its files and signs; the window
// names a game, never a path.
import { invoke } from "@tauri-apps/api/core";

/** What «Предложить изменение» published. */
export interface ChangeProposed {
  /** The key of the offer: the BLAKE3 of its listing, 64 hex; shown by
   * its first 8. */
  id: string;
  slot: number;
  changed: number;
  added: number;
  removed: number;
}

/** An own offer to the game, the newest first. */
export interface OwnChange {
  /** The key of the offer, 64 hex. */
  id: string;
  slot: number;
  signedAt: number;
  /** «Отозвать» was pressed: the revocation is given away. */
  withdrawn: boolean;
  /** The offer of the working folder of the game. */
  working: boolean;
  /** «принято в релизе №N»: the release that took it withdrew it. */
  acceptedIn: number | null;
}

/** «Предложить изменение» from the working folder; `null` — refused in the
 * native window. */
export function changePropose(gameKey: string) {
  return invoke<ChangeProposed | null>("change_propose", { gameKey });
}

/** «Отозвать»: the own offer in `slot` (a line of `changeStatus`) is
 * revoked, whatever folder it was made from. */
export function changeWithdraw(gameKey: string, slot: number) {
  return invoke<void>("change_withdraw", { gameKey, slot });
}

/** The own offers to `gameKey`; empty without an account. */
export function changeStatus(gameKey: string) {
  return invoke<OwnChange[]>("change_status", { gameKey });
}
