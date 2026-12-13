export const MCP_OAUTH_HANDOFF_PARAM = "mcp_oauth";

export type McpOAuthHandoff =
  | "connected"
  | "authorized"
  | "authorization-required"
  | "connect-failed"
  | "failed";

const OUTCOMES: ReadonlySet<string> = new Set<McpOAuthHandoff>([
  "connected",
  "authorized",
  "authorization-required",
  "connect-failed",
  "failed",
]);

let pending: McpOAuthHandoff | null = null;

export function captureMcpOAuthHandoff(search: string): void {
  const value = new URLSearchParams(search).get(MCP_OAUTH_HANDOFF_PARAM);
  pending = OUTCOMES.has(value ?? "") ? (value as McpOAuthHandoff) : null;
}

export function takeMcpOAuthHandoff(): McpOAuthHandoff | null {
  const outcome = pending;
  pending = null;
  return outcome;
}

export function mcpOAuthHandoffProblem(outcome: McpOAuthHandoff | null): string | null {
  switch (outcome) {
    case "authorization-required":
      return "The provider signed you in, but the MCP server still needs authorization. Try signing in again.";
    case "connect-failed":
      return "Your sign-in was saved, but the MCP server couldn't connect. Check its address and the error shown, then try again.";
    case "failed":
      return "The MCP sign-in couldn't finish. It may have expired, been cancelled, or already been used. Start it again.";
    case "connected":
    case "authorized":
    case null:
      return null;
  }
}
