import * as api from "./api";
import { useRpc } from "./rpcCache";

/**
 * What the account received (`payment_income`): cached, read again by itself
 * every minute and when the window gets the focus. `null` until it is read,
 * without a wallet and without the backend. Display only: the sums are proven
 * transfers, the game and the group are what their sender wrote.
 */
export function useIncome(wallet: string | null | undefined) {
  const { value } = useRpc<api.Income>(
    api.desktop && wallet ? "income" : null,
    () => api.paymentIncome(),
    { ttl: 60_000, poll: 60_000 },
  );
  return value ?? null;
}
