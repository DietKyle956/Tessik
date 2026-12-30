import { describe, expect, test } from "bun:test";
import { readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import {
  AutonomyLevel,
  BridgeOpenerKind,
  BridgeTheme,
  CardAuthor,
  CardStatus,
  CheckSource,
  CheckStatus,
  CutoffKind,
  ErrorCode,
  ModelRole,
  NoticeLevel,
  ProjectKind,
  Provider,
  ProviderVerification,
  SessionKind,
  SessionRenewedReason,
  SessionRenewedResumeFailure,
  SessionStatusState,
  ThinkingLevel,
  ToolOrigin,
  TurnCutoffStatus,
  decodeAutonomyLevel,
  decodeBridgeEnvelope,
  decodeBridgeOpenerKind,
  decodeBridgeTheme,
  decodeCard,
  decodeCardAction,
  decodeCardAnsweredEvent,
  decodeCardAuthor,
  decodeCardCheck,
  decodeCardCreatedEvent,
  decodeCardEffect,
  decodeCardEvidence,
  decodeCardEvidenceSnapshot,
  decodeCardMessage,
  decodeCardMessagesResponse,
  decodeCardReadEvent,
  decodeCardRepliedEvent,
  decodeCardResolution,
  decodeCardResolutionResult,
  decodeCardRevision,
  decodeCardRevisedEvent,
  decodeCardSnapshot,
  decodeCardStatus,
  decodeCardWithdrawnEvent,
  decodeCheckFact,
  decodeCheckSource,
  decodeCheckStatus,
  decodeCommandRequest,
  decodeCommandResponse,
  decodeCutoffKind,
  decodeErrorCode,
  decodeErrorEnvelope,
  decodeErrorFrame,
  decodeEventFrame,
  decodeEventsResponse,
  decodeHelloFrame,
  decodeHubNameSetEvent,
  decodeMetaResponse,
  decodeModelRole,
  decodeModelRoleAssignments,
  decodeModelRoleChangedEvent,
  decodeModelRoleOverrides,
  decodeNoticeLevel,
  decodeProjectCreatedEvent,
  decodeProjectCurvedBindingChangedEvent,
  decodeProjectDefaultRepoChangedEvent,
  decodeProjectKind,
  decodeProjectSnapshot,
  decodeProjectUpdatedEvent,
  decodeProjectsResponse,
  decodeRepositoriesResponse,
  decodeRepository,
  decodeRepositoryCreatedEvent,
  decodeRepositoryDetail,
  decodeRepositoryRemovedEvent,
  decodeRepositoryUpdatedEvent,
  decodeProvider,
  decodeProviderStatus,
  decodeProviderStatusChangedEvent,
  decodeProviderVerification,
  decodeResyncRequiredFrame,
  decodeRoleAssignment,
  decodeSessionEvent,
  decodeSessionKind,
  decodeSessionRenewedEvent,
  decodeSessionRenewedReason,
  decodeSessionRenewedResumeFailure,
  decodeSessionSnapshot,
  decodeSessionStatusState,
  decodeSessionTruncationMarker,
  decodeSettings,
  decodeSnapshot,
  decodeStreamFrame,
  decodeSubMindAnswer,
  decodeSubscribeStreamFrame,
  decodeThinkingLevel,
  decodeToolOrigin,
  decodeTurnCutoff,
  decodeTurnCutoffDismissedEvent,
  decodeTurnCutoffOpenedEvent,
  decodeTurnCutoffResolvedEvent,
  decodeTurnCutoffStatus,
  decodeUnsubscribeStreamFrame,
  decodeUsageRecordedEvent,
  decodeWake,
  decodeWakeKind,
  decodeWakeRecipient,
  decodeWakeStatus,
  decodeWelcomeFrame,
  encodeAutonomyLevel,
  encodeCard,
  encodeCardAction,
  encodeCardAnsweredEvent,
  encodeCardAuthor,
  encodeCardCreatedEvent,
  encodeCardEffect,
  encodeCardEvidence,
  encodeCardMessage,
  encodeCardMessagesResponse,
  encodeCardReadEvent,
  encodeCardRepliedEvent,
  encodeCardResolution,
  encodeCardResolutionResult,
  encodeCardRevision,
  encodeCardRevisedEvent,
  encodeCardSnapshot,
  encodeCardStatus,
  encodeCardWithdrawnEvent,
  encodeCheckFact,
  encodeCheckSource,
  encodeCheckStatus,
  encodeCommandRequest,
  encodeCommandResponse,
  encodeCutoffKind,
  encodeErrorCode,
  encodeErrorEnvelope,
  encodeErrorFrame,
  encodeEventFrame,
  encodeEventsResponse,
  encodeHelloFrame,
  encodeHubNameSetEvent,
  encodeMetaResponse,
  encodeModelRole,
  encodeModelRoleAssignments,
  encodeModelRoleChangedEvent,
  encodeModelRoleOverrides,
  encodeNoticeLevel,
  encodeProvider,
  encodeProviderStatus,
  encodeProviderStatusChangedEvent,
  encodeProviderVerification,
  encodeProjectCreatedEvent,
  encodeProjectCurvedBindingChangedEvent,
  encodeProjectDefaultRepoChangedEvent,
  encodeProjectKind,
  encodeProjectSnapshot,
  encodeProjectUpdatedEvent,
  encodeProjectsResponse,
  encodeRepositoriesResponse,
  encodeRepository,
  encodeRepositoryCreatedEvent,
  encodeRepositoryDetail,
  encodeRepositoryRemovedEvent,
  encodeRepositoryUpdatedEvent,
  encodeResyncRequiredFrame,
  encodeRoleAssignment,
  encodeSessionEvent,
  encodeSessionKind,
  encodeSessionRenewedEvent,
  encodeSessionRenewedReason,
  encodeSessionRenewedResumeFailure,
  encodeSessionSnapshot,
  encodeSessionStatusState,
  encodeSnapshot,
  encodeStreamFrame,
  encodeSubMindAnswer,
  encodeSubscribeStreamFrame,
  encodeThinkingLevel,
  encodeToolOrigin,
  encodeTurnCutoff,
  encodeTurnCutoffDismissedEvent,
  encodeTurnCutoffOpenedEvent,
  encodeTurnCutoffResolvedEvent,
  encodeTurnCutoffStatus,
  encodeUnsubscribeStreamFrame,
  encodeUsageRecordedEvent,
  encodeWake,
  encodeWakeKind,
  encodeWakeRecipient,
  encodeWakeStatus,
  encodeWelcomeFrame,
  encodeBridgeEnvelope,
  encodeBridgeOpenerKind,
  encodeBridgeTheme,
} from "./generated";

const FIXTURE_DIR = fileURLToPath(
  new URL("../../../../contract/fixtures/", import.meta.url),
);

type Mutator = (root: Record<string, unknown>) => void;

interface FixtureCase {
  name: string;
  category: string;
  decode: (input: unknown) => unknown;
  roundTrip: (input: unknown) => string;
  mutate: Mutator;
}

async function readFixture(name: string): Promise<string> {
  return Bun.file(
    new URL(`../../../../contract/fixtures/${name}`, import.meta.url),
  ).text();
}

function objectAt(
  record: Record<string, unknown>,
  key: string,
): Record<string, unknown> {
  const value = record[key];
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new Error(`fixture field ${key} is not an object`);
  }
  return value as Record<string, unknown>;
}

function firstItemAt(
  record: Record<string, unknown>,
  key: string,
): Record<string, unknown> {
  const value = record[key];
  if (!Array.isArray(value) || value.length === 0) {
    throw new Error(`fixture field ${key} is not a non-empty array`);
  }
  const item = value[0];
  if (typeof item !== "object" || item === null || Array.isArray(item)) {
    throw new Error(`fixture field ${key}[0] is not an object`);
  }
  return item as Record<string, unknown>;
}

function addUnknownField(
  record: Record<string, unknown>,
  key = "unknownField",
): void {
  record[key] = { ignored: true };
}

function defineFixture<T>(
  name: string,
  category: string,
  decode: (input: unknown) => T,
  encode: (value: T) => string,
  mutate: Mutator,
): FixtureCase {
  return {
    name,
    category,
    decode: (input) => decode(input),
    roundTrip: (input) => encode(decode(input)),
    mutate,
  };
}

function defineDetailErrorFixture(name: string): FixtureCase {
  return defineFixture(
    name,
    "error",
    decodeErrorEnvelope,
    encodeErrorEnvelope,
    (root) => {
      addUnknownField(root);
      const error = objectAt(root, "error");
      addUnknownField(error, "unknownErrorField");
      addUnknownField(objectAt(error, "details"), "unknownDetailField");
    },
  );
}

const FIXTURES: readonly FixtureCase[] = [
  defineFixture(
    "answer_card_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "answer_card_command_answers.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      const content = objectAt(command, "content");
      addUnknownField(content);
      addUnknownField(firstItemAt(content, "answers"));
    },
  ),
  defineFixture(
    "bridge_action.json",
    "bridge-action",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_activate.json",
    "bridge-activate",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_collect.json",
    "bridge-collect",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_collected.json",
    "bridge-collected",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      addUnknownField(firstItemAt(content, "values"));
    },
  ),
  defineFixture(
    "bridge_expand_request.json",
    "bridge-expand-request",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_find_marks.json",
    "bridge-find-marks",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_find_page.json",
    "bridge-find-page",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_init.json",
    "bridge-init",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      addUnknownField(firstItemAt(content, "answers"));
      addUnknownField(firstItemAt(content, "draft"));
      addUnknownField(objectAt(content, "surface"));
    },
  ),
  defineFixture(
    "bridge_key_offer.json",
    "bridge-key-offer",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_opener_request.json",
    "bridge-opener-request",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_ping.json",
    "bridge-ping",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_pong.json",
    "bridge-pong",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_read_text.json",
    "bridge-read-text",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_read_text_result.json",
    "bridge-read-text-result",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_ready.json",
    "bridge-ready",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_resize.json",
    "bridge-resize",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "bridge_theme.json",
    "bridge-theme",
    decodeBridgeEnvelope,
    encodeBridgeEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "card.json",
    "card",
    decodeCard,
    encodeCard,
    (root) => {
      addUnknownField(root);
      addUnknownField(root, "kind");
      const action = firstItemAt(root, "actions");
      addUnknownField(action);
      addUnknownField(objectAt(action, "effect"));
    },
  ),
  defineFixture(
    "card_note.json",
    "card",
    decodeCard,
    encodeCard,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_message.json",
    "card-message",
    decodeCardMessage,
    encodeCardMessage,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_messages_response.json",
    "card-messages",
    decodeCardMessagesResponse,
    encodeCardMessagesResponse,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "messages"));
    },
  ),
  defineFixture(
    "card_read_event.json",
    "event",
    decodeCardReadEvent,
    encodeCardReadEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_read_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "card_replied_event.json",
    "event",
    decodeCardRepliedEvent,
    encodeCardRepliedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_replied_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "card_answered_event.json",
    "event",
    decodeCardAnsweredEvent,
    encodeCardAnsweredEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_answered_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "card_resolution_effect_failed.json",
    "card-resolution",
    decodeCardResolution,
    encodeCardResolution,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      const content = objectAt(result, "content");
      addUnknownField(content);
      const effect = objectAt(content, "effect");
      addUnknownField(effect);
      addUnknownField(objectAt(effect, "content"));
    },
  ),
  defineFixture(
    "card_resolution_effect_succeeded.json",
    "card-resolution",
    decodeCardResolution,
    encodeCardResolution,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      const content = objectAt(result, "content");
      addUnknownField(content);
      const effect = objectAt(content, "effect");
      addUnknownField(effect);
      addUnknownField(objectAt(effect, "content"));
    },
  ),
  defineFixture(
    "card_resolution_reply.json",
    "card-resolution",
    decodeCardResolution,
    encodeCardResolution,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "answers"));
      addUnknownField(objectAt(root, "result"));
    },
  ),
  defineFixture(
    "card_revision.json",
    "card-revision",
    decodeCardRevision,
    encodeCardRevision,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_revision_media_scripts.json",
    "card-revision",
    decodeCardRevision,
    encodeCardRevision,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "card_action.json",
    "card-action",
    decodeCardAction,
    encodeCardAction,
    (root) => {
      addUnknownField(root);
      const effect = objectAt(root, "effect");
      addUnknownField(effect);
      addUnknownField(objectAt(effect, "content"));
    },
  ),
  defineFixture(
    "card_effect.json",
    "card-effect",
    decodeCardEffect,
    encodeCardEffect,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "card_effect_use_other_provider.json",
    "card-effect",
    decodeCardEffect,
    encodeCardEffect,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "card_evidence.json",
    "card-evidence",
    decodeCardEvidence,
    encodeCardEvidence,
    (root) => {
      addUnknownField(root);
      const pictures = objectAt(root, "pictures");
      addUnknownField(pictures);
      addUnknownField(firstItemAt(pictures, "before"));
      addUnknownField(firstItemAt(pictures, "after"));
      addUnknownField(firstItemAt(root, "checks"));
    },
  ),
  defineFixture(
    "card_snapshot.json",
    "card-snapshot",
    decodeCardSnapshot,
    encodeCardSnapshot,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "actions"));
    },
  ),
  defineFixture(
    "card_snapshot_with_evidence.json",
    "card-snapshot",
    decodeCardSnapshot,
    encodeCardSnapshot,
    (root) => {
      addUnknownField(root);
      const evidence = objectAt(root, "evidence");
      addUnknownField(evidence);
      addUnknownField(evidence, "whatChanged");
      const pictures = objectAt(evidence, "pictures");
      addUnknownField(pictures);
      addUnknownField(firstItemAt(pictures, "before"));
      addUnknownField(firstItemAt(pictures, "after"));
      addUnknownField(firstItemAt(evidence, "checks"));
    },
  ),
  defineFixture(
    "card_created_event.json",
    "event",
    decodeCardCreatedEvent,
    encodeCardCreatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_revised_event.json",
    "event",
    decodeCardRevisedEvent,
    encodeCardRevisedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_with_evidence.json",
    "card",
    decodeCard,
    encodeCard,
    (root) => {
      addUnknownField(root);
      const action = firstItemAt(root, "actions");
      addUnknownField(action);
      const effect = objectAt(action, "effect");
      addUnknownField(effect);
      addUnknownField(objectAt(effect, "content"));
      const evidence = objectAt(root, "evidence");
      addUnknownField(evidence);
      const pictures = objectAt(evidence, "pictures");
      addUnknownField(pictures);
      addUnknownField(firstItemAt(pictures, "before"));
      addUnknownField(firstItemAt(pictures, "after"));
      addUnknownField(firstItemAt(evidence, "checks"));
    },
  ),
  defineFixture(
    "card_withdrawn_event.json",
    "event",
    decodeCardWithdrawnEvent,
    encodeCardWithdrawnEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "card_withdrawn_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "check_fact_github.json",
    "check-fact",
    decodeCheckFact,
    encodeCheckFact,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "check_fact_local.json",
    "check-fact",
    decodeCheckFact,
    encodeCheckFact,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "withdraw_card_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "reply_to_card_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "mark_card_read_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "meta.json",
    "meta",
    decodeMetaResponse,
    encodeMetaResponse,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "model_role_assignments.json",
    "model-roles",
    decodeModelRoleAssignments,
    encodeModelRoleAssignments,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "mind"));
      addUnknownField(objectAt(root, "drone"));
      addUnknownField(objectAt(root, "specialCircumstances"));
    },
  ),
  defineFixture(
    "model_role_overrides.json",
    "model-roles",
    decodeModelRoleOverrides,
    encodeModelRoleOverrides,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "drone"));
    },
  ),
  defineFixture(
    "set_role_override_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "clear_role_override_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "role_override_set_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      const content = objectAt(result, "content");
      addUnknownField(content);
      addUnknownField(objectAt(content, "assignment"));
    },
  ),
  defineFixture(
    "role_override_cleared_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "model_role_changed_event.json",
    "event",
    decodeModelRoleChangedEvent,
    encodeModelRoleChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "model_role_changed_cleared_event.json",
    "event",
    decodeModelRoleChangedEvent,
    encodeModelRoleChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "provider_status.json",
    "provider-status",
    decodeProviderStatus,
    encodeProviderStatus,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "provider_status_changed_event.json",
    "event",
    decodeProviderStatusChangedEvent,
    encodeProviderStatusChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "provider_status_changed_removed_event.json",
    "event",
    decodeProviderStatusChangedEvent,
    encodeProviderStatusChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "provider_key_removed_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "provider_key_saved_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "provider_key_verified_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "remove_provider_key_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "save_provider_key_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "verify_provider_key_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "clear_project_curved_binding_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "create_project_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "update_project_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "set_project_curved_binding_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "project_created_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "project_updated_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "project_curved_binding_changed_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "project_created_event.json",
    "event",
    decodeProjectCreatedEvent,
    encodeProjectCreatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "project_updated_event.json",
    "event",
    decodeProjectUpdatedEvent,
    encodeProjectUpdatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "project_curved_binding_changed_event.json",
    "event",
    decodeProjectCurvedBindingChangedEvent,
    encodeProjectCurvedBindingChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "project_curved_binding_cleared_event.json",
    "event",
    decodeProjectCurvedBindingChangedEvent,
    encodeProjectCurvedBindingChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "project_snapshot.json",
    "project-snapshot",
    decodeProjectSnapshot,
    encodeProjectSnapshot,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "projects_response.json",
    "projects",
    decodeProjectsResponse,
    encodeProjectsResponse,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "projects"));
    },
  ),
  defineFixture(
    "create_repository_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "update_repository_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "remove_repository_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "set_project_default_repo_command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "repository_created_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "repository_updated_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "repository_removed_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "project_default_repo_changed_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "repository.json",
    "repository",
    decodeRepository,
    encodeRepository,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "checks"));
    },
  ),
  defineFixture(
    "repository_detail.json",
    "repository-detail",
    decodeRepositoryDetail,
    encodeRepositoryDetail,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "checks"));
    },
  ),
  defineFixture(
    "repositories_response.json",
    "repositories",
    decodeRepositoriesResponse,
    encodeRepositoriesResponse,
    (root) => {
      addUnknownField(root);
      addUnknownField(firstItemAt(root, "repositories"));
    },
  ),
  defineFixture(
    "project_default_repo_changed_event.json",
    "event",
    decodeProjectDefaultRepoChangedEvent,
    encodeProjectDefaultRepoChangedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "repository_created_event.json",
    "event",
    decodeRepositoryCreatedEvent,
    encodeRepositoryCreatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "repository_updated_event.json",
    "event",
    decodeRepositoryUpdatedEvent,
    encodeRepositoryUpdatedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "repository_removed_event.json",
    "event",
    decodeRepositoryRemovedEvent,
    encodeRepositoryRemovedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineDetailErrorFixture("error_branches_must_differ.json"),
  defineDetailErrorFixture("error_check_command_empty.json"),
  defineDetailErrorFixture("error_check_name_duplicate.json"),
  defineDetailErrorFixture("error_check_name_empty.json"),
  defineDetailErrorFixture("error_default_repo_not_in_project.json"),
  defineDetailErrorFixture("error_github_remote_url_unexpected.json"),
  defineDetailErrorFixture("error_github_slug_unexpected.json"),
  defineDetailErrorFixture("error_integration_branch_invalid.json"),
  defineDetailErrorFixture("error_invalid_repository_name.json"),
  defineDetailErrorFixture("error_local_path_not_absolute.json"),
  defineDetailErrorFixture("error_local_path_not_found.json"),
  defineDetailErrorFixture("error_local_path_not_git_repository.json"),
  defineDetailErrorFixture("error_local_path_required.json"),
  defineDetailErrorFixture("error_missing_branch.json"),
  defineDetailErrorFixture("error_personal_project_locked.json"),
  defineDetailErrorFixture("error_personal_project_locked_curved_binding.json"),
  defineDetailErrorFixture("error_personal_project_locked_default_repo_id.json"),
  defineDetailErrorFixture("error_personal_project_locked_repository.json"),
  defineDetailErrorFixture("error_release_branch_invalid.json"),
  defineDetailErrorFixture("error_repository_is_default.json"),
  defineDetailErrorFixture("error_repository_kind_unsupported.json"),
  defineDetailErrorFixture("error_required_check_duplicate.json"),
  defineDetailErrorFixture("error_required_check_empty.json"),
  defineDetailErrorFixture("error_risky_path_invalid.json"),
  defineDetailErrorFixture("error_too_many_checks.json"),
  defineDetailErrorFixture("error_too_many_required_checks.json"),
  defineDetailErrorFixture("error_too_many_risky_paths.json"),
  defineFixture(
    "role_assignment.json",
    "role-assignment",
    decodeRoleAssignment,
    encodeRoleAssignment,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "role_assignment_sub_mind.json",
    "role-assignment",
    decodeRoleAssignment,
    encodeRoleAssignment,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_answered.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_abstained.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_failed.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_no_model.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_timeout.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_rate_limited.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_key_rejected.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "sub_mind_answer_aborted.json",
    "sub-mind-answer",
    decodeSubMindAnswer,
    encodeSubMindAnswer,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "snapshot.json",
    "snapshot",
    decodeSnapshot,
    encodeSnapshot,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "settings"), "unknownSetting");
    },
  ),
  defineFixture(
    "turn_cutoff.json",
    "turn-cutoff",
    decodeTurnCutoff,
    encodeTurnCutoff,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "turn_cutoff_opened_event.json",
    "event",
    decodeTurnCutoffOpenedEvent,
    encodeTurnCutoffOpenedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "turn_cutoff_resolved_event.json",
    "event",
    decodeTurnCutoffResolvedEvent,
    encodeTurnCutoffResolvedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "turn_cutoff_dismissed_event.json",
    "event",
    decodeTurnCutoffDismissedEvent,
    encodeTurnCutoffDismissedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "events.json",
    "events",
    decodeEventsResponse,
    encodeEventsResponse,
    (root) => {
      addUnknownField(root);
      const event = firstItemAt(root, "events");
      addUnknownField(event);
      addUnknownField(objectAt(event, "actor"));
      addUnknownField(objectAt(event, "refs"));
      addUnknownField(objectAt(event, "payload"));
    },
  ),
  defineFixture(
    "command.json",
    "command",
    decodeCommandRequest,
    encodeCommandRequest,
    (root) => {
      addUnknownField(root);
      const command = objectAt(root, "command");
      addUnknownField(command);
      addUnknownField(objectAt(command, "content"));
    },
  ),
  defineFixture(
    "command_response.json",
    "command-result",
    decodeCommandResponse,
    encodeCommandResponse,
    (root) => {
      addUnknownField(root);
      const result = objectAt(root, "result");
      addUnknownField(result);
      addUnknownField(objectAt(result, "content"));
    },
  ),
  defineFixture(
    "hub_name_set_event.json",
    "event",
    decodeHubNameSetEvent,
    encodeHubNameSetEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "session_renewed_event.json",
    "event",
    decodeSessionRenewedEvent,
    encodeSessionRenewedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "session_renewed_resume_failure_event.json",
    "event",
    decodeSessionRenewedEvent,
    encodeSessionRenewedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "session_renewed_context_overflow_event.json",
    "event",
    decodeSessionRenewedEvent,
    encodeSessionRenewedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "usage_recorded_event.json",
    "event",
    decodeUsageRecordedEvent,
    encodeUsageRecordedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "usage_recorded_event_absent_optional.json",
    "event",
    decodeUsageRecordedEvent,
    encodeUsageRecordedEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "actor"));
      addUnknownField(objectAt(root, "refs"));
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "error.json",
    "error",
    decodeErrorEnvelope,
    encodeErrorEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"), "unknownErrorField");
    },
  ),
  defineFixture(
    "error_without_request_id.json",
    "error",
    decodeErrorEnvelope,
    encodeErrorEnvelope,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"), "unknownErrorField");
    },
  ),
  defineFixture(
    "wake_card_answered.json",
    "wake",
    decodeWake,
    encodeWake,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "refs"));
      const payload = objectAt(root, "payload");
      addUnknownField(payload);
      const content = objectAt(payload, "content");
      addUnknownField(content);
      addUnknownField(firstItemAt(content, "answers"));
      addUnknownField(objectAt(content, "result"));
    },
  ),
  defineFixture(
    "wake_card_replied.json",
    "wake",
    decodeWake,
    encodeWake,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "refs"));
      const payload = objectAt(root, "payload");
      addUnknownField(payload);
      addUnknownField(objectAt(payload, "content"));
    },
  ),
  defineFixture(
    "ws_hello.json",
    "ws-hello",
    decodeHelloFrame,
    encodeHelloFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_welcome.json",
    "ws-welcome",
    decodeWelcomeFrame,
    encodeWelcomeFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_event.json",
    "ws-event",
    decodeEventFrame,
    encodeEventFrame,
    (root) => {
      addUnknownField(root);
      const event = objectAt(root, "event");
      addUnknownField(event);
      addUnknownField(objectAt(event, "actor"));
      addUnknownField(objectAt(event, "refs"));
      addUnknownField(objectAt(event, "payload"));
    },
  ),
  defineFixture(
    "ws_error.json",
    "ws-error",
    decodeErrorFrame,
    encodeErrorFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "error"));
    },
  ),
  defineFixture(
    "ws_resync_required.json",
    "ws-resync",
    decodeResyncRequiredFrame,
    encodeResyncRequiredFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "ws_stream.json",
    "ws-stream",
    decodeStreamFrame,
    encodeStreamFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "payload"));
    },
  ),
  defineFixture(
    "ws_subscribe_stream.json",
    "ws-subscribe",
    decodeSubscribeStreamFrame,
    encodeSubscribeStreamFrame,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "topic"));
    },
  ),
  defineFixture(
    "ws_unsubscribe_stream.json",
    "ws-unsubscribe",
    decodeUnsubscribeStreamFrame,
    encodeUnsubscribeStreamFrame,
    (root) => {
      addUnknownField(root);
    },
  ),
  defineFixture(
    "session_user_message.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_assistant_message.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      const block = firstItemAt(content, "blocks");
      addUnknownField(block);
      addUnknownField(objectAt(block, "content"));
      addUnknownField(objectAt(content, "usage"));
    },
  ),
  defineFixture(
    "session_assistant_message_usage_without_cost.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      const block = firstItemAt(content, "blocks");
      addUnknownField(block);
      addUnknownField(objectAt(block, "content"));
      addUnknownField(objectAt(content, "usage"));
    },
  ),
  defineFixture(
    "session_assistant_message_without_usage.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      const block = firstItemAt(content, "blocks");
      addUnknownField(block);
      addUnknownField(objectAt(block, "content"));
    },
  ),
  defineFixture(
    "session_tool_call_started.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_tool_call_started_truncated.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_tool_call_finished.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_tool_call_finished_truncated.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_turn_failed.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_turn_failed_minimal.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_context_compacted.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_context_compacted_minimal.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_model_changed.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_model_changed_thinking.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_notice.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_assistant_delta.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_thinking_delta.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_steering_updated.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_status.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_process_exited.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_process_exited_without_exit_code.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
  defineFixture(
    "session_snapshot.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      const content = objectAt(root, "content");
      addUnknownField(content);
      const activeMessage = objectAt(content, "activeMessage");
      addUnknownField(activeMessage);
      const block = firstItemAt(activeMessage, "blocks");
      addUnknownField(block);
      addUnknownField(objectAt(block, "content"));
      addUnknownField(firstItemAt(content, "pendingTools"));
    },
  ),
  defineFixture(
    "session_snapshot_idle.json",
    "session",
    decodeSessionEvent,
    encodeSessionEvent,
    (root) => {
      addUnknownField(root);
      addUnknownField(objectAt(root, "content"));
    },
  ),
];

describe("canonical fixtures", () => {
  test("cover every fixture file on disk and every contract category", () => {
    const names = readdirSync(FIXTURE_DIR)
      .filter((name) => name.endsWith(".json"))
      .sort();
    expect(names).toEqual(FIXTURES.map((fixture) => fixture.name).sort());

    const categories = FIXTURES.map((fixture) => fixture.category).sort();
    expect(categories).toEqual([
      "bridge-action",
      "bridge-activate",
      "bridge-collect",
      "bridge-collected",
      "bridge-expand-request",
      "bridge-find-marks",
      "bridge-find-page",
      "bridge-init",
      "bridge-key-offer",
      "bridge-opener-request",
      "bridge-ping",
      "bridge-pong",
      "bridge-read-text",
      "bridge-read-text-result",
      "bridge-ready",
      "bridge-resize",
      "bridge-theme",
      "card",
      "card",
      "card",
      "card-action",
      "card-effect",
      "card-effect",
      "card-evidence",
      "card-message",
      "card-messages",
      "card-resolution",
      "card-resolution",
      "card-resolution",
      "card-revision",
      "card-revision",
      "card-snapshot",
      "card-snapshot",
      "check-fact",
      "check-fact",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "command-result",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "error",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "event",
      "events",
      "meta",
      "model-roles",
      "model-roles",
      "project-snapshot",
      "projects",
      "provider-status",
      "repositories",
      "repository",
      "repository-detail",
      "role-assignment",
      "role-assignment",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "session",
      "snapshot",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "sub-mind-answer",
      "turn-cutoff",
      "wake",
      "wake",
      "ws-error",
      "ws-event",
      "ws-hello",
      "ws-resync",
      "ws-stream",
      "ws-subscribe",
      "ws-unsubscribe",
      "ws-welcome",
    ]);
  });

  for (const fixture of FIXTURES) {
    test(`${fixture.name} round-trips byte-identically through generated decoders/encoders`, async () => {
      const raw = await readFixture(fixture.name);
      expect(raw.endsWith("\n")).toBe(true);
      expect(raw.slice(0, -1).includes("\n")).toBe(false);
      expect(raw).toBe(`${JSON.stringify(JSON.parse(raw))}\n`);

      const parsed = JSON.parse(raw) as unknown;
      const decoded = fixture.decode(raw);
      expect(decoded).toEqual(parsed);
      expect(fixture.decode(parsed)).toEqual(decoded);

      expect(fixture.roundTrip(raw)).toBe(raw);
      expect(fixture.roundTrip(parsed)).toBe(raw);
      expect(fixture.decode(fixture.roundTrip(raw))).toEqual(decoded);
    });

    test(`${fixture.name} ignores unknown top-level and nested fields`, async () => {
      const raw = await readFixture(fixture.name);
      const mutated = JSON.parse(raw) as Record<string, unknown>;
      fixture.mutate(mutated);
      const mutatedJson = JSON.stringify(mutated);
      expect(mutatedJson).not.toBe(raw.trimEnd());

      const decoded = fixture.decode(mutated);
      expect(decoded).toEqual(JSON.parse(raw));

      expect(fixture.roundTrip(mutated)).toBe(raw);
      expect(fixture.roundTrip(mutatedJson)).toBe(raw);
    });
  }

  test("role override fixtures decode typed commands, results, and events", async () => {
    const setCommand = decodeCommandRequest(
      await readFixture("set_role_override_command.json"),
    );
    expect(setCommand.command).toEqual({
      type: "set_role_override",
      content: {
        role: "special_circumstances",
        provider: "zai",
        modelId: "glm-5.3-flashx",
        thinkingLevel: "high",
      },
    });

    const clearCommand = decodeCommandRequest(
      await readFixture("clear_role_override_command.json"),
    );
    expect(clearCommand.command).toEqual({
      type: "clear_role_override",
      content: { role: "mind" },
    });

    const setResponse = decodeCommandResponse(
      await readFixture("role_override_set_response.json"),
    );
    expect(setResponse.result).toEqual({
      type: "role_override_set",
      content: {
        role: "special_circumstances",
        assignment: {
          provider: "zai",
          modelId: "glm-5.3-flashx",
          thinkingLevel: "high",
        },
      },
    });

    const clearedResponse = decodeCommandResponse(
      await readFixture("role_override_cleared_response.json"),
    );
    expect(clearedResponse.result).toEqual({
      type: "role_override_cleared",
      content: { role: "mind" },
    });

    const changed = decodeModelRoleChangedEvent(
      await readFixture("model_role_changed_event.json"),
    );
    expect(changed).toEqual({
      seq: 1,
      type: "model_role_changed",
      actor: { kind: "host" },
      createdAt: "2026-12-16T16:50:20.617Z",
      refs: {
        projectId: null,
        taskId: null,
        droneId: null,
        cardId: null,
        sessionId: null,
      },
      payload: {
        role: "special_circumstances",
        provider: "zai",
        modelId: "glm-5.3-flashx",
        thinkingLevel: "high",
      },
    });

    const cleared = decodeModelRoleChangedEvent(
      await readFixture("model_role_changed_cleared_event.json"),
    );
    expect(cleared.payload).toEqual({ role: "mind" });
  });

  test("provider key fixtures decode typed commands, results, and events", async () => {
    const saveCommand = decodeCommandRequest(
      await readFixture("save_provider_key_command.json"),
    );
    expect(saveCommand.command).toEqual({
      type: "save_provider_key",
      content: {
        provider: "deepseek",
        key: "fixture-provider-key-value",
      },
    });

    const removeCommand = decodeCommandRequest(
      await readFixture("remove_provider_key_command.json"),
    );
    expect(removeCommand.command).toEqual({
      type: "remove_provider_key",
      content: { provider: "zai" },
    });

    const verifyCommand = decodeCommandRequest(
      await readFixture("verify_provider_key_command.json"),
    );
    expect(verifyCommand.command).toEqual({
      type: "verify_provider_key",
      content: { provider: "deepseek" },
    });

    const savedResponse = decodeCommandResponse(
      await readFixture("provider_key_saved_response.json"),
    );
    expect(savedResponse.result).toEqual({
      type: "provider_key_saved",
      content: {
        provider: "deepseek",
        configured: true,
        verification: "verified",
      },
    });

    const removedResponse = decodeCommandResponse(
      await readFixture("provider_key_removed_response.json"),
    );
    expect(removedResponse.result).toEqual({
      type: "provider_key_removed",
      content: {
        provider: "zai",
        configured: false,
        verification: "unverified",
      },
    });

    const verifiedResponse = decodeCommandResponse(
      await readFixture("provider_key_verified_response.json"),
    );
    expect(verifiedResponse.result).toEqual({
      type: "provider_key_verified",
      content: {
        provider: "zai",
        configured: true,
        verification: "verified",
      },
    });

    const changed = decodeProviderStatusChangedEvent(
      await readFixture("provider_status_changed_event.json"),
    );
    expect(changed).toEqual({
      seq: 3,
      type: "provider_status_changed",
      actor: { kind: "host" },
      createdAt: "2026-12-16T16:54:00.000Z",
      refs: {
        projectId: null,
        taskId: null,
        droneId: null,
        cardId: null,
        sessionId: null,
      },
      payload: {
        provider: "deepseek",
        configured: true,
        verification: "verified",
      },
    });

    const removed = decodeProviderStatusChangedEvent(
      await readFixture("provider_status_changed_removed_event.json"),
    );
    expect(removed.payload).toEqual({
      provider: "zai",
      configured: false,
      verification: "unverified",
    });
  });

  test("project contract fixtures decode typed commands, results, events, and errors", async () => {
    const createCommand = decodeCommandRequest(
      await readFixture("create_project_command.json"),
    );
    expect(createCommand.command).toEqual({
      type: "create_project",
      content: { autonomy: "open_pr", key: "ACME", name: "Acme Operations" },
    });

    const updateCommand = decodeCommandRequest(
      await readFixture("update_project_command.json"),
    );
    expect(updateCommand.command).toEqual({
      type: "update_project",
      content: {
        autonomy: "ask",
        name: "Acme Refined",
        projectId: "0190d8f0-0000-7000-8000-000000000003",
      },
    });

    const setBindingCommand = decodeCommandRequest(
      await readFixture("set_project_curved_binding_command.json"),
    );
    expect(setBindingCommand.command).toEqual({
      type: "set_project_curved_binding",
      content: {
        curvedBaseUrl: "https://tracker.example.com",
        curvedProjectKey: "TES",
        projectId: "0190d8f0-0000-7000-8000-000000000006",
      },
    });

    const clearBindingCommand = decodeCommandRequest(
      await readFixture("clear_project_curved_binding_command.json"),
    );
    expect(clearBindingCommand.command).toEqual({
      type: "clear_project_curved_binding",
      content: { projectId: "0190d8f0-0000-7000-8000-000000000006" },
    });

    const createdResponse = decodeCommandResponse(
      await readFixture("project_created_response.json"),
    );
    expect(createdResponse.result).toEqual({
      type: "project_created",
      content: {
        autonomy: "open_pr",
        createdAt: "2026-12-30T09:00:00.000Z",
        curvedBaseUrl: null,
        curvedProjectKey: null,
        defaultRepoId: null,
        id: "0190d8f0-0000-7000-8000-000000000003",
        key: "ACME",
        kind: "standard",
        name: "Acme Operations",
        updatedAt: "2026-12-30T09:00:00.000Z",
      },
    });

    const updatedResponse = decodeCommandResponse(
      await readFixture("project_updated_response.json"),
    );
    expect(updatedResponse.result).toEqual({
      type: "project_updated",
      content: {
        autonomy: "ask",
        createdAt: "2026-12-30T09:00:00.000Z",
        curvedBaseUrl: null,
        curvedProjectKey: null,
        defaultRepoId: null,
        id: "0190d8f0-0000-7000-8000-000000000003",
        key: "ACME",
        kind: "standard",
        name: "Acme Refined",
        updatedAt: "2026-12-30T09:05:00.000Z",
      },
    });

    const boundResponse = decodeCommandResponse(
      await readFixture("project_curved_binding_changed_response.json"),
    );
    expect(boundResponse.result).toEqual({
      type: "project_curved_binding_changed",
      content: {
        autonomy: "local_merge",
        createdAt: "2026-12-30T09:00:00.000Z",
        curvedBaseUrl: "https://tracker.example.com",
        curvedProjectKey: "TES",
        defaultRepoId: null,
        id: "0190d8f0-0000-7000-8000-000000000006",
        key: "BETA",
        kind: "standard",
        name: "Beta Program",
        updatedAt: "2026-12-30T09:10:00.000Z",
      },
    });

    const projects = decodeProjectsResponse(
      await readFixture("projects_response.json"),
    );
    expect(projects.projects).toHaveLength(3);
    expect(projects.projects[0]).toEqual({
      autonomy: "local_merge",
      createdAt: "2026-12-30T09:00:00.000Z",
      curvedBaseUrl: null,
      curvedProjectKey: null,
      defaultRepoId: null,
      id: "0190d8f0-0000-7000-8000-000000000001",
      key: "PERSONAL",
      kind: "personal",
      name: "Personal",
      updatedAt: "2026-12-30T09:00:00.000Z",
    });
    expect(projects.projects[1].key).toBe("ACME");
    expect(projects.projects[1].kind).toBe("standard");
    expect(projects.projects[2].curvedBaseUrl).toBe(
      "https://tracker.example.com",
    );
    expect(projects.projects[2].curvedProjectKey).toBe("TES");

    const snapshotRow = decodeProjectSnapshot(
      await readFixture("project_snapshot.json"),
    );
    expect(snapshotRow).toEqual({
      autonomy: "open_pr",
      createdAt: "2026-12-30T09:00:00.000Z",
      curvedBaseUrl: null,
      curvedProjectKey: null,
      defaultRepoId: null,
      id: "0190d8f0-0000-7000-8000-000000000003",
      key: "ACME",
      kind: "standard",
      name: "Acme Operations",
      repositories: [],
      updatedAt: "2026-12-30T09:00:00.000Z",
    });

    const created = decodeProjectCreatedEvent(
      await readFixture("project_created_event.json"),
    );
    expect(created).toEqual({
      seq: 7,
      type: "project_created",
      actor: { kind: "host" },
      createdAt: "2026-12-30T09:00:00.000Z",
      refs: {
        projectId: "0190d8f0-0000-7000-8000-000000000003",
        taskId: null,
        droneId: null,
        cardId: null,
        sessionId: null,
      },
      payload: {
        autonomy: "open_pr",
        key: "ACME",
        kind: "standard",
        name: "Acme Operations",
      },
    });

    const updated = decodeProjectUpdatedEvent(
      await readFixture("project_updated_event.json"),
    );
    expect(updated.seq).toBe(8);
    expect(updated.payload).toEqual({
      autonomy: "ask",
      key: "ACME",
      name: "Acme Refined",
    });

    const changed = decodeProjectCurvedBindingChangedEvent(
      await readFixture("project_curved_binding_changed_event.json"),
    );
    expect(changed.seq).toBe(9);
    expect(changed.refs.projectId).toBe(
      "0190d8f0-0000-7000-8000-000000000006",
    );
    expect(changed.payload).toEqual({
      curvedBaseUrl: "https://tracker.example.com",
      curvedProjectKey: "TES",
      key: "BETA",
    });

    const cleared = decodeProjectCurvedBindingChangedEvent(
      await readFixture("project_curved_binding_cleared_event.json"),
    );
    expect(cleared.seq).toBe(10);
    expect(cleared.payload).toEqual({ key: "BETA" });
    expect(cleared.payload).not.toHaveProperty("curvedBaseUrl");
    expect(cleared.payload).not.toHaveProperty("curvedProjectKey");
    expect(encodeProjectCurvedBindingChangedEvent(cleared)).not.toContain(
      "curvedBaseUrl",
    );

    const lockedError = decodeErrorEnvelope(
      await readFixture("error_personal_project_locked.json"),
    );
    expect(lockedError.error).toEqual({
      code: "personal_project_locked",
      details: { field: "autonomy" },
      message: "personal project is locked",
      retryable: false,
    });
    expect(lockedError.error.requestId).toBeUndefined();

    const lockedCurvedBindingError = decodeErrorEnvelope(
      await readFixture("error_personal_project_locked_curved_binding.json"),
    );
    expect(lockedCurvedBindingError.error).toEqual({
      code: "personal_project_locked",
      details: { field: "curvedBinding" },
      message: "personal project is locked",
      retryable: false,
    });
    expect(lockedCurvedBindingError.error.requestId).toBeUndefined();
  });

  test("usage_recorded fixtures carry attribution and keep absent optionals distinct", async () => {
    const full = decodeUsageRecordedEvent(
      await readFixture("usage_recorded_event.json"),
    );
    expect(full.seq).toBe(1);
    expect(full.type).toBe("usage_recorded");
    expect(full.actor).toEqual({ kind: "host" });
    expect(full.createdAt).toBe("2026-12-16T16:54:00.000Z");
    expect(full.refs).toEqual({
      projectId: "0190d8f0-0000-7000-8000-000000000003",
      taskId: "0190d8f0-0000-7000-8000-000000000004",
      droneId: "0190d8f0-0000-7000-8000-000000000005",
      cardId: null,
      sessionId: "0190d8f0-0000-7000-8000-000000000902",
    });
    expect(full.payload).toEqual({
      usageId: "0190d8f0-0000-7000-8000-000000000501",
      role: "drone",
      provider: "deepseek",
      modelId: "deepseek-v4-flash",
      messageId: "0190d8f0-0000-7000-8000-000000000302",
      inputTokens: 1200,
      outputTokens: 340,
      cacheReadTokens: 100,
      cacheWriteTokens: 50,
      totalTokens: 1690,
      reasoningTokens: 80,
      contextTokens: 2048,
      costInputUsd: 0.0012,
      costOutputUsd: 0.0034,
      costCacheReadUsd: 0.0001,
      costCacheWriteUsd: 0.0002,
      costTotalUsd: 0.0049,
    });

    const absentRaw = await readFixture(
      "usage_recorded_event_absent_optional.json",
    );
    const absent = decodeUsageRecordedEvent(absentRaw);
    expect(absent.seq).toBe(2);
    expect(absent.type).toBe("usage_recorded");
    expect(absent.createdAt).toBe("2026-12-16T16:54:30.000Z");
    expect(absent.refs).toEqual({
      projectId: null,
      taskId: null,
      droneId: null,
      cardId: null,
      sessionId: "0190d8f0-0000-7000-8000-000000000903",
    });
    expect(absent.payload).toEqual({
      usageId: "0190d8f0-0000-7000-8000-000000000502",
      role: "mind",
      provider: "deepseek",
      modelId: "deepseek-v4-flash",
      messageId: "0190d8f0-0000-7000-8000-000000000303",
      inputTokens: 100,
      outputTokens: 25,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 125,
    });
    for (const field of [
      "reasoningTokens",
      "contextTokens",
      "costInputUsd",
      "costOutputUsd",
      "costCacheReadUsd",
      "costCacheWriteUsd",
      "costTotalUsd",
    ]) {
      expect(absent.payload).not.toHaveProperty(field);
      expect(encodeUsageRecordedEvent(absent)).not.toContain(`"${field}"`);
    }
    expect(absent.payload).toHaveProperty("cacheReadTokens", 0);
    expect(absent.payload).toHaveProperty("cacheWriteTokens", 0);
    expect(absentRaw).not.toContain("cost");
  });

  test("usage_recorded payload keeps explicit zero cost distinct from absent", () => {
    const wire =
      '{"actor":{"kind":"host"},"createdAt":"2026-12-16T16:55:00.000Z","payload":{"cacheReadTokens":0,"cacheWriteTokens":0,"costTotalUsd":0,"inputTokens":0,"messageId":"0190d8f0-0000-7000-8000-000000000304","modelId":"deepseek-v4-flash","outputTokens":0,"provider":"deepseek","role":"mind","totalTokens":0,"usageId":"0190d8f0-0000-7000-8000-000000000503"},"refs":{"cardId":null,"droneId":null,"projectId":null,"sessionId":null,"taskId":null},"seq":3,"type":"usage_recorded"}';
    const event = decodeUsageRecordedEvent(wire);
    expect(event.payload.costTotalUsd).toBe(0);
    expect(event.payload).toHaveProperty("costTotalUsd", 0);
    expect(event.payload).not.toHaveProperty("costInputUsd");
    expect(event.payload.inputTokens).toBe(0);
    const encoded = encodeUsageRecordedEvent(event);
    expect(encoded).toContain('"costTotalUsd":0');
    expect(encoded).not.toContain("costInputUsd");
  });

  test("snapshot settings carry resolved defaults and unconfigured providers", async () => {
    const snapshot = decodeSnapshot(await readFixture("snapshot.json"));
    expect(snapshot.settings.modelRoles).toBeDefined();
    expect(snapshot.settings).toEqual({
      modelRoleOverrides: {},
      modelRoles: {
        mind: {
          provider: Provider.Deepseek,
          modelId: "deepseek-v4-flash",
          thinkingLevel: ThinkingLevel.High,
        },
        drone: {
          provider: Provider.Deepseek,
          modelId: "deepseek-v4-flash",
          thinkingLevel: ThinkingLevel.High,
        },
        specialCircumstances: {
          provider: Provider.Zai,
          modelId: "glm-5.3-flashx",
          thinkingLevel: ThinkingLevel.High,
        },
      },
      providerStatus: [
        {
          provider: Provider.Deepseek,
          configured: false,
          verification: ProviderVerification.Unverified,
        },
        {
          provider: Provider.Zai,
          configured: false,
          verification: ProviderVerification.Unverified,
        },
      ],
    });
  });

  test("settings omit absent additive fields", () => {
    const settings = decodeSettings(
      JSON.stringify({ modelRoleOverrides: {}, providerStatus: [] }),
    );
    expect(settings.modelRoles).toBeUndefined();
  });

  test("ModelRole, ThinkingLevel, and ProviderVerification wire values round-trip", () => {
    const roles: readonly [ModelRole, string][] = [
      [ModelRole.Mind, "mind"],
      [ModelRole.Drone, "drone"],
      [ModelRole.SpecialCircumstances, "special_circumstances"],
      [ModelRole.SubMind, "sub_mind"],
    ];
    for (const [value, wire] of roles) {
      expect(decodeModelRole(JSON.stringify(wire))).toBe(value);
      expect(encodeModelRole(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeModelRole(JSON.stringify("future_role"))).toThrow();

    const levels: readonly [ThinkingLevel, string][] = [
      [ThinkingLevel.Off, "off"],
      [ThinkingLevel.Minimal, "minimal"],
      [ThinkingLevel.Low, "low"],
      [ThinkingLevel.Medium, "medium"],
      [ThinkingLevel.High, "high"],
      [ThinkingLevel.Xhigh, "xhigh"],
      [ThinkingLevel.Max, "max"],
      [ThinkingLevel.Auto, "auto"],
    ];
    for (const [value, wire] of levels) {
      expect(decodeThinkingLevel(JSON.stringify(wire))).toBe(value);
      expect(encodeThinkingLevel(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeThinkingLevel(JSON.stringify("future_level"))).toThrow();

    const verifications: readonly [ProviderVerification, string][] = [
      [ProviderVerification.Verified, "verified"],
      [ProviderVerification.Rejected, "rejected"],
      [ProviderVerification.Unverified, "unverified"],
    ];
    for (const [value, wire] of verifications) {
      expect(decodeProviderVerification(JSON.stringify(wire))).toBe(value);
      expect(encodeProviderVerification(value)).toBe(
        `${JSON.stringify(wire)}\n`,
      );
    }
    expect(() =>
      decodeProviderVerification(JSON.stringify("future_verification")),
    ).toThrow();
  });

  test("ProjectKind and AutonomyLevel wire values round-trip", () => {
    const kinds: readonly [ProjectKind, string][] = [
      [ProjectKind.Personal, "personal"],
      [ProjectKind.Standard, "standard"],
    ];
    for (const [value, wire] of kinds) {
      expect(decodeProjectKind(JSON.stringify(wire))).toBe(value);
      expect(encodeProjectKind(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeProjectKind(JSON.stringify("future_kind"))).toThrow();

    const levels: readonly [AutonomyLevel, string][] = [
      [AutonomyLevel.Ask, "ask"],
      [AutonomyLevel.LocalMerge, "local_merge"],
      [AutonomyLevel.OpenPr, "open_pr"],
    ];
    for (const [value, wire] of levels) {
      expect(decodeAutonomyLevel(JSON.stringify(wire))).toBe(value);
      expect(encodeAutonomyLevel(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeAutonomyLevel(JSON.stringify("future_level"))).toThrow();
  });
});

describe("card contract coverage", () => {
  test("CardAuthor wire values round-trip", () => {
    const cases: readonly [CardAuthor, string][] = [
      [CardAuthor.Mind, "mind"],
      [CardAuthor.Drone, "drone"],
      [CardAuthor.Host, "host"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeCardAuthor(JSON.stringify(wire))).toBe(value);
      expect(encodeCardAuthor(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeCardAuthor(JSON.stringify("future_author"))).toThrow();
  });

  test("SessionKind wire values round-trip", () => {
    const cases: readonly [SessionKind, string][] = [
      [SessionKind.Mind, "mind"],
      [SessionKind.Drone, "drone"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeSessionKind(JSON.stringify(wire))).toBe(value);
      expect(encodeSessionKind(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeSessionKind(JSON.stringify("future_kind"))).toThrow();
  });

  test("SessionRenewedReason wire values round-trip", () => {
    const cases: readonly [SessionRenewedReason, string][] = [
      [SessionRenewedReason.PromptChanged, "prompt_changed"],
      [SessionRenewedReason.ToolsChanged, "tools_changed"],
      [SessionRenewedReason.WorktreeChanged, "worktree_changed"],
      [SessionRenewedReason.FileMissing, "file_missing"],
      [SessionRenewedReason.FileCorrupt, "file_corrupt"],
      [SessionRenewedReason.ContextOverflow, "context_overflow"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeSessionRenewedReason(JSON.stringify(wire))).toBe(value);
      expect(encodeSessionRenewedReason(value)).toBe(
        `${JSON.stringify(wire)}\n`,
      );
    }
    expect(() =>
      decodeSessionRenewedReason(JSON.stringify("future_reason")),
    ).toThrow();
  });

  test("SessionRenewedResumeFailure wire values round-trip", () => {
    const cases: readonly [SessionRenewedResumeFailure, string][] = [
      [
        SessionRenewedResumeFailure.ReportedFileMismatch,
        "reported_file_mismatch",
      ],
      [
        SessionRenewedResumeFailure.ReportedFileInvalid,
        "reported_file_invalid",
      ],
      [
        SessionRenewedResumeFailure.ReportedFileSymlink,
        "reported_file_symlink",
      ],
      [
        SessionRenewedResumeFailure.StoredFileRefInvalid,
        "stored_file_ref_invalid",
      ],
      [
        SessionRenewedResumeFailure.ProviderKeyMissing,
        "provider_key_missing",
      ],
      [
        SessionRenewedResumeFailure.KeychainUnavailable,
        "keychain_unavailable",
      ],
      [SessionRenewedResumeFailure.KeychainFailure, "keychain_failure"],
      [
        SessionRenewedResumeFailure.LaunchConfigInvalid,
        "launch_config_invalid",
      ],
      [
        SessionRenewedResumeFailure.LaunchEnvironmentInvalid,
        "launch_environment_invalid",
      ],
      [SessionRenewedResumeFailure.LaunchHookFailed, "launch_hook_failed"],
      [
        SessionRenewedResumeFailure.LaunchArgumentsRejected,
        "launch_arguments_rejected",
      ],
      [SessionRenewedResumeFailure.LaunchIoFailed, "launch_io_failed"],
      [
        SessionRenewedResumeFailure.ResumeStampInvalid,
        "resume_stamp_invalid",
      ],
      [SessionRenewedResumeFailure.RpcFraming, "rpc_framing"],
      [SessionRenewedResumeFailure.RpcQueueOverflow, "rpc_queue_overflow"],
      [SessionRenewedResumeFailure.RpcCommandTimeout, "rpc_command_timeout"],
      [SessionRenewedResumeFailure.RpcProcessExited, "rpc_process_exited"],
      [SessionRenewedResumeFailure.RpcIo, "rpc_io"],
      [SessionRenewedResumeFailure.RpcDisposed, "rpc_disposed"],
      [
        SessionRenewedResumeFailure.RpcCapabilityMismatch,
        "rpc_capability_mismatch",
      ],
      [SessionRenewedResumeFailure.RpcProtocol, "rpc_protocol"],
      [
        SessionRenewedResumeFailure.RpcHandshakeTimeout,
        "rpc_handshake_timeout",
      ],
    ];
    for (const [value, wire] of cases) {
      expect(decodeSessionRenewedResumeFailure(JSON.stringify(wire))).toBe(value);
      expect(encodeSessionRenewedResumeFailure(value)).toBe(
        `${JSON.stringify(wire)}\n`,
      );
    }
    expect(() =>
      decodeSessionRenewedResumeFailure(JSON.stringify("future_failure")),
    ).toThrow();
  });

  test("CardStatus wire values round-trip", () => {
    const cases: readonly [CardStatus, string][] = [
      [CardStatus.Open, "open"],
      [CardStatus.Answered, "answered"],
      [CardStatus.Withdrawn, "withdrawn"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeCardStatus(JSON.stringify(wire))).toBe(value);
      expect(encodeCardStatus(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeCardStatus(JSON.stringify("future_status"))).toThrow();
  });

  test("CheckStatus wire values round-trip", () => {
    const cases: readonly [CheckStatus, string][] = [
      [CheckStatus.Running, "running"],
      [CheckStatus.Passed, "passed"],
      [CheckStatus.Failed, "failed"],
      [CheckStatus.Skipped, "skipped"],
      [CheckStatus.Unknown, "unknown"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeCheckStatus(JSON.stringify(wire))).toBe(value);
      expect(encodeCheckStatus(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeCheckStatus(JSON.stringify("future_status"))).toThrow();
    expect(() => decodeCheckStatus(JSON.stringify("Passed"))).toThrow();
    expect(() => decodeCheckStatus(JSON.stringify(""))).toThrow();
    expect(() => decodeCheckStatus(1)).toThrow();
    expect(() => decodeCheckStatus(null)).toThrow();
    expect(() =>
      decodeCardCheck({ name: "ci", status: "flaky" }),
    ).toThrow();
  });

  test("CheckSource wire values round-trip", () => {
    const cases: readonly [CheckSource, string][] = [
      [CheckSource.Local, "local"],
      [CheckSource.Github, "github"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeCheckSource(JSON.stringify(wire))).toBe(value);
      expect(encodeCheckSource(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeCheckSource(JSON.stringify("future_source"))).toThrow();
    expect(() => decodeCheckSource(JSON.stringify("GitHub"))).toThrow();
    expect(() => decodeCheckSource(JSON.stringify(""))).toThrow();
    expect(() => decodeCheckSource(1)).toThrow();
    expect(() => decodeCheckSource(null)).toThrow();
  });

  test("CardEffect encodes and decodes all four payload variants", () => {
    const cutoffId = "0190d8f0-0000-7000-8000-000000000901";
    const cases = [
      {
        input: {
          type: "open_provider_settings",
          content: { provider: "deepseek" },
        },
        wire:
          '{"content":{"provider":"deepseek"},"type":"open_provider_settings"}\n',
      },
      {
        input: { type: "retry_turn", content: { cutoffId } },
        wire: `{"content":{"cutoffId":"${cutoffId}"},"type":"retry_turn"}\n`,
      },
      {
        input: {
          type: "use_other_provider",
          content: {
            targetRole: "drone",
            provider: "zai",
            cutoffId,
          },
        },
        wire: `{"content":{"cutoffId":"${cutoffId}","provider":"zai","targetRole":"drone"},"type":"use_other_provider"}\n`,
      },
      {
        input: {
          type: "use_other_provider",
          content: {
            targetRole: "special_circumstances",
            provider: "zai",
            cutoffId: null,
          },
        },
        wire:
          '{"content":{"cutoffId":null,"provider":"zai","targetRole":"special_circumstances"},"type":"use_other_provider"}\n',
      },
      {
        input: { type: "start_new_session", content: { cutoffId } },
        wire: `{"content":{"cutoffId":"${cutoffId}"},"type":"start_new_session"}\n`,
      },
    ] as const;
    for (const testCase of cases) {
      const decoded = decodeCardEffect(testCase.input);
      expect(decoded).toEqual(testCase.input);
      expect(encodeCardEffect(decoded)).toBe(testCase.wire);
      expect(decodeCardEffect(testCase.wire)).toEqual(testCase.input);
    }
  });

  test("CardEffect rejects unknown tags and missing payload fields", () => {
    expect(() => decodeCardEffect({ type: "future_effect" })).toThrow();
    expect(() =>
      decodeCardEffect({ type: "future_effect", content: {} }),
    ).toThrow();
    expect(() => decodeCardEffect({})).toThrow();
    expect(() => decodeCardEffect({ type: 1 })).toThrow();
    expect(() =>
      decodeCardEffect({ type: "open_provider_settings" }),
    ).toThrow();
    expect(() =>
      decodeCardEffect({ type: "open_provider_settings", content: {} }),
    ).toThrow();
    expect(() =>
      decodeCardEffect({
        type: "open_provider_settings",
        content: { provider: "bogus" },
      }),
    ).toThrow();
    expect(() => decodeCardEffect({ type: "retry_turn" })).toThrow();
    expect(() =>
      decodeCardEffect({ type: "retry_turn", content: {} }),
    ).toThrow();
    expect(() =>
      decodeCardEffect({
        type: "use_other_provider",
        content: { targetRole: "drone", provider: "zai", cutoffId: 7 },
      }),
    ).toThrow();
    expect(() =>
      decodeCardEffect({ type: "start_new_session", content: {} }),
    ).toThrow();
  });

  test("use_other_provider encodes a null cutoff as explicit null", async () => {
    const raw = await readFixture("card_effect_use_other_provider.json");
    expect(raw).toContain('"cutoffId":null');
    expect(raw).toContain('"targetRole":"special_circumstances"');
    const decoded = decodeCardEffect(raw);
    expect(decoded).toEqual({
      type: "use_other_provider",
      content: {
        targetRole: "special_circumstances",
        provider: "zai",
        cutoffId: null,
      },
    });
    expect(encodeCardEffect(decoded)).toBe(raw);

    // An absent cutoffId decodes to null like other nullable wire fields and
    // re-encodes as the explicit null.
    expect(
      decodeCardEffect({
        type: "use_other_provider",
        content: { targetRole: "special_circumstances", provider: "zai" },
      }),
    ).toEqual(decoded);
  });

  test("CardEffect ignores unknown fields on wire objects and content", () => {
    const decoded = decodeCardEffect({
      type: "retry_turn",
      content: {
        cutoffId: "0190d8f0-0000-7000-8000-000000000901",
        futureContentField: { ignored: true },
      },
      futureEffectField: { ignored: true },
    });
    expect(decoded).toEqual({
      type: "retry_turn",
      content: { cutoffId: "0190d8f0-0000-7000-8000-000000000901" },
    });
  });

  test("card fixtures derive decision and note without a kind field", async () => {
    const decision = decodeCard(await readFixture("card.json"));
    const note = decodeCard(await readFixture("card_note.json"));
    const snapshot = decodeCardSnapshot(await readFixture("card_snapshot.json"));
    const revision = decodeCardRevision(await readFixture("card_revision.json"));
    const mediaRevision = decodeCardRevision(
      await readFixture("card_revision_media_scripts.json"),
    );
    const created = decodeCardCreatedEvent(
      await readFixture("card_created_event.json"),
    );

    expect(decision.actions.length).toBeGreaterThan(0);
    expect(note.actions.length).toBe(0);
    expect(snapshot.actions.length).toBeGreaterThan(0);

    expect(decision).not.toHaveProperty("kind");
    expect(note).not.toHaveProperty("kind");
    expect(snapshot).not.toHaveProperty("kind");
    expect(decision).not.toHaveProperty("body");
    expect(note).not.toHaveProperty("body");
    expect(snapshot).not.toHaveProperty("body");

    expect(encodeCard(decision)).not.toContain('"kind"');
    expect(encodeCard(note)).not.toContain('"kind"');
    expect(encodeCardSnapshot(snapshot)).not.toContain('"kind"');
    expect(revision.body).toBe("<p>Try again when ready.</p>");
    expect(mediaRevision.sha256).toBe(
      "8575d72b0cfc5fb2b3a7209893bbbd56c0db0575183e063704fd19fe5eebd934",
    );
    expect(mediaRevision.body).toContain("data:image/png;base64,");
    expect(mediaRevision.body).toContain("data:image/jpeg;base64,");
    expect(mediaRevision.body).toContain("data:image/gif;base64,");
    expect(mediaRevision.body).toContain("data:image/webp;base64,");
    expect(mediaRevision.body).toContain("<script>");
    expect(created.type).toBe("card_created");
  });

  test("evidence is omitted from cards and snapshots that lack it", async () => {
    const card = decodeCard(await readFixture("card.json"));
    const note = decodeCard(await readFixture("card_note.json"));
    const snapshot = decodeCardSnapshot(await readFixture("card_snapshot.json"));

    expect(card).not.toHaveProperty("evidence");
    expect(note).not.toHaveProperty("evidence");
    expect(snapshot).not.toHaveProperty("evidence");
    expect(encodeCard(card)).not.toContain('"evidence"');
    expect(encodeCard(note)).not.toContain('"evidence"');
    expect(encodeCardSnapshot(snapshot)).not.toContain('"evidence"');
  });

  test("card evidence fixtures decode typed fields and snapshot omits narrative", async () => {
    const evidenceRaw = await readFixture("card_evidence.json");
    const evidence = decodeCardEvidence(evidenceRaw);

    expect(evidence.whatChanged).toBe(
      "Added typed Card evidence and check projection",
    );
    expect(evidence.verified).toBe("Rust contract and core tests pass");
    expect(evidence.risk).toBe(
      "Low; additive fields with absent-by-default encoding",
    );
    expect(evidence.notDone).toBe("Desktop and iOS host chrome rendering");
    expect(evidence.pictures.before).toEqual([
      {
        artifactId: "0190d8f0-0000-7000-8000-000000000201",
        caption: "Before",
        alt: "Card without evidence",
      },
    ]);
    expect(evidence.pictures.before[0]).not.toHaveProperty("isNew");
    expect(evidence.pictures.after).toEqual([
      {
        artifactId: "0190d8f0-0000-7000-8000-000000000202",
        caption: "After",
        alt: "Card showing evidence rows",
        isNew: true,
      },
    ]);
    expect(evidence.checks).toEqual([
      {
        name: "cargo test -p tessik-core",
        status: CheckStatus.Passed,
        summary: "All core tests passed",
        logArtifactId: "0190d8f0-0000-7000-8000-000000000203",
      },
      {
        name: "swift test",
        status: CheckStatus.Skipped,
        summary: "Updated in a later unit",
      },
    ]);
    expect(evidence.checks[1]).not.toHaveProperty("logArtifactId");
    expect(encodeCardEvidence(evidence)).toBe(evidenceRaw);

    const card = decodeCard(await readFixture("card_with_evidence.json"));
    expect(card.id).toBe("0190d8f0-0000-7000-8000-000000000101");
    expect(card.evidence).toEqual(evidence);

    const snapshotRaw = JSON.parse(
      await readFixture("card_snapshot_with_evidence.json"),
    ) as { evidence: unknown };
    const snapshot = decodeCardSnapshot(
      await readFixture("card_snapshot_with_evidence.json"),
    );
    expect(snapshot.evidence).toEqual({
      pictures: evidence.pictures,
      checks: evidence.checks,
    });
    expect(decodeCardEvidenceSnapshot(snapshotRaw.evidence)).toEqual({
      pictures: evidence.pictures,
      checks: evidence.checks,
    });

    for (const narrative of [
      "whatChanged",
      "verified",
      "risk",
      "notDone",
    ]) {
      expect(snapshot.evidence).not.toHaveProperty(narrative);
    }
    const encodedSnapshot = JSON.parse(encodeCardSnapshot(snapshot)) as {
      evidence: Record<string, unknown>;
    };
    expect(Object.keys(encodedSnapshot.evidence).sort()).toEqual([
      "checks",
      "pictures",
    ]);
  });

  test("check fact fixtures decode typed fields and explicit nulls", async () => {
    const localRaw = await readFixture("check_fact_local.json");
    const local = decodeCheckFact(localRaw);
    expect(local).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000301",
      repoId: "0190d8f0-0000-7000-8000-000000000310",
      taskId: null,
      droneId: null,
      commitSha: "0123456789abcdef0123456789abcdef01234567",
      source: CheckSource.Local,
      name: "cargo test -p tessik-core",
      status: CheckStatus.Passed,
      summary: "All core tests passed",
      logArtifactId: "0190d8f0-0000-7000-8000-000000000203",
      observedAt: "2026-12-20T10:15:30.000Z",
    });
    expect(local).not.toHaveProperty("externalId");
    expect(local).not.toHaveProperty("changeRef");
    expect(localRaw).toContain('"taskId":null');
    expect(localRaw).toContain('"droneId":null');
    expect(localRaw).not.toContain("externalId");
    expect(localRaw).not.toContain("changeRef");
    expect(encodeCheckFact(local)).toBe(localRaw);

    const github = decodeCheckFact(await readFixture("check_fact_github.json"));
    expect(github).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000302",
      repoId: "0190d8f0-0000-7000-8000-000000000310",
      taskId: "0190d8f0-0000-7000-8000-000000000004",
      droneId: "0190d8f0-0000-7000-8000-000000000005",
      commitSha: "fedcba9876543210fedcba9876543210fedcba98",
      source: CheckSource.Github,
      name: "CI / build",
      status: CheckStatus.Failed,
      summary: "1 failing job",
      externalId: "check-run:98765",
      logArtifactId: "0190d8f0-0000-7000-8000-000000000203",
      changeRef: "owner/repo#42",
      observedAt: "2026-12-20T11:00:00.000Z",
    });

    const localRawObject = JSON.parse(localRaw) as Record<string, unknown>;
    expect(() =>
      decodeCheckFact({ ...localRawObject, status: "flaky" }),
    ).toThrow();
    expect(() =>
      decodeCheckFact({ ...localRawObject, source: "gitlab" }),
    ).toThrow();
    const missingSummary = { ...localRawObject };
    delete missingSummary.summary;
    expect(() => decodeCheckFact(missingSummary)).toThrow();
  });
});

describe("error contract coverage", () => {
  test("ErrorCode wire values round-trip", () => {
    const cases: readonly [ErrorCode, string][] = [
      [ErrorCode.InvalidCommand, "invalid_command"],
      [ErrorCode.Unauthorized, "unauthorized"],
      [ErrorCode.Forbidden, "forbidden"],
      [ErrorCode.NotFound, "not_found"],
      [ErrorCode.Conflict, "conflict"],
      [ErrorCode.ProtocolIncompatible, "protocol_incompatible"],
      [ErrorCode.RateLimited, "rate_limited"],
      [ErrorCode.UnsupportedTopic, "unsupported_topic"],
      [ErrorCode.SubscriptionLimit, "subscription_limit"],
      [ErrorCode.RangeNotSatisfiable, "range_not_satisfiable"],
      [ErrorCode.Internal, "internal"],
      [ErrorCode.RuntimeUnavailable, "runtime_unavailable"],
      [ErrorCode.KeychainUnavailable, "keychain_unavailable"],
      [ErrorCode.KeychainFailure, "keychain_failure"],
      [ErrorCode.PersonalProjectLocked, "personal_project_locked"],
      [ErrorCode.MissingBranch, "missing_branch"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeErrorCode(JSON.stringify(wire))).toBe(value);
      expect(encodeErrorCode(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeErrorCode(JSON.stringify("future_error_code"))).toThrow();
  });
});

describe("bridge contract coverage", () => {
  test("BridgeTheme wire values round-trip", () => {
    const cases: readonly [BridgeTheme, string][] = [
      [BridgeTheme.Dark, "dark"],
      [BridgeTheme.Light, "light"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeBridgeTheme(JSON.stringify(wire))).toBe(value);
      expect(encodeBridgeTheme(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeBridgeTheme(JSON.stringify("future_theme"))).toThrow();
  });

  test("BridgeOpenerKind wire values round-trip", () => {
    const cases: readonly [BridgeOpenerKind, string][] = [
      [BridgeOpenerKind.ArtifactViewer, "artifact_viewer"],
      [BridgeOpenerKind.DraftInsertion, "draft_insertion"],
      [BridgeOpenerKind.ExternalLink, "external_link"],
    ];
    for (const [value, wire] of cases) {
      expect(decodeBridgeOpenerKind(JSON.stringify(wire))).toBe(value);
      expect(encodeBridgeOpenerKind(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeBridgeOpenerKind(JSON.stringify("future_kind"))).toThrow();
  });

  test("BridgeEnvelope rejects unknown tags", () => {
    expect(() =>
      decodeBridgeEnvelope({ type: "future_message", content: {} }),
    ).toThrow();
    expect(() => decodeBridgeEnvelope({})).toThrow();
    expect(() => decodeBridgeEnvelope({ type: 1, content: {} })).toThrow();
    expect(() => decodeBridgeEnvelope({ type: "ready" })).toThrow();
  });

  test("BridgeInit omits absent optional fields on encode", () => {
    const decoded = decodeBridgeEnvelope({
      type: "init",
      content: {
        documentId: "0190d8f0-0000-7000-8000-000000000102",
        theme: "light",
        answers: [],
        draft: [],
        surface: {
          actionIds: [],
          questions: [],
          reads: [],
          expandParts: [],
          openerArtifacts: [],
          openerExternalLinks: [],
          openerDraftInsertion: false,
        },
        held: false,
      },
    });
    const encoded = encodeBridgeEnvelope(decoded);
    expect(encoded.includes('"textScale"')).toBe(false);
    expect(encoded.includes('"expandState"')).toBe(false);
  });
});

describe("card answer, resolution, and wake contract coverage", () => {
  test("CardResolutionResult encodes and decodes all wire tags", () => {
    const reply = decodeCardResolutionResult({ type: "reply_choice" });
    expect(reply).toEqual({ type: "reply_choice" });
    expect(encodeCardResolutionResult(reply)).toBe(
      `${JSON.stringify({ type: "reply_choice" })}\n`,
    );
    expect(decodeCardResolutionResult(encodeCardResolutionResult(reply))).toEqual(
      reply,
    );

    const cutoffId = "0190d8f0-0000-7000-8000-000000000901";
    const succeeded = decodeCardResolutionResult({
      type: "effect_succeeded",
      content: {
        effect: { type: "retry_turn", content: { cutoffId } },
      },
    });
    expect(succeeded).toEqual({
      type: "effect_succeeded",
      content: {
        effect: { type: "retry_turn", content: { cutoffId } },
      },
    });
    expect(encodeCardResolutionResult(succeeded)).toBe(
      `{"content":{"effect":{"content":{"cutoffId":"${cutoffId}"},"type":"retry_turn"}},"type":"effect_succeeded"}\n`,
    );
    expect(decodeCardResolutionResult(encodeCardResolutionResult(succeeded))).toEqual(
      succeeded,
    );

    const failed = decodeCardResolutionResult({
      type: "effect_failed",
      content: {
        effect: {
          type: "use_other_provider",
          content: { targetRole: "drone", provider: "zai", cutoffId },
        },
        message: "provider is not configured",
      },
    });
    expect(failed).toEqual({
      type: "effect_failed",
      content: {
        effect: {
          type: "use_other_provider",
          content: { targetRole: "drone", provider: "zai", cutoffId },
        },
        message: "provider is not configured",
      },
    });
    expect(encodeCardResolutionResult(failed)).toBe(
      `{"content":{"effect":{"content":{"cutoffId":"${cutoffId}","provider":"zai","targetRole":"drone"},"type":"use_other_provider"},"message":"provider is not configured"},"type":"effect_failed"}\n`,
    );

    expect(() =>
      decodeCardResolutionResult({ type: "future_result" }),
    ).toThrow();
    expect(() => decodeCardResolutionResult({ type: 1 })).toThrow();
    expect(() => decodeCardResolutionResult({})).toThrow();
    expect(() =>
      decodeCardResolutionResult({ type: "effect_succeeded" }),
    ).toThrow();
    expect(() =>
      decodeCardResolutionResult({
        type: "effect_succeeded",
        content: { effect: { type: "retry_turn" } },
      }),
    ).toThrow();
  });

  test("Wake unit enums round-trip documented wire values", () => {
    for (const wire of ["mind", "drone"]) {
      const decoded = decodeWakeRecipient(JSON.stringify(wire));
      expect(decoded).toBe(wire);
      expect(encodeWakeRecipient(decoded)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeWakeRecipient(JSON.stringify("future_rec")).toThrow());

    const kinds = [
      "drone_report",
      "drone_failed",
      "drone_cancelled",
      "drone_card",
      "card_answered",
      "card_replied",
    ];
    for (const wire of kinds) {
      const decoded = decodeWakeKind(JSON.stringify(wire));
      expect(decoded).toBe(wire);
      expect(encodeWakeKind(decoded)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeWakeKind(JSON.stringify("future_kind"))).toThrow();

    for (const wire of ["pending", "delivered", "acknowledged"]) {
      const decoded = decodeWakeStatus(JSON.stringify(wire));
      expect(decoded).toBe(wire);
      expect(encodeWakeStatus(decoded)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeWakeStatus(JSON.stringify("future_status"))).toThrow();
  });

  test("Wake encodes nullable fields as explicit null", async () => {
    const raw = await readFixture("wake_card_answered.json");
    const wake = decodeWake(raw);
    const encoded = encodeWake(wake);
    expect(encoded).toBe(raw);
    for (const key of ["acknowledgedAt", "batchId", "deliveredAt"]) {
      expect(encoded).toContain(`"${key}":null`);
    }
  });

  test("card revision, withdrawal, and withdrawal command fixtures decode typed fields", async () => {
    const revised = decodeCardRevisedEvent(
      await readFixture("card_revised_event.json"),
    );
    expect(revised.seq).toBe(2);
    expect(revised.type).toBe("card_revised");
    expect(revised.payload.status).toBe("open");
    expect(revised.payload.title).toBe("Could not reach DeepSeek");

    const withdrawn = decodeCardWithdrawnEvent(
      await readFixture("card_withdrawn_event.json"),
    );
    expect(withdrawn.seq).toBe(3);
    expect(withdrawn.type).toBe("card_withdrawn");
    expect(withdrawn.payload.status).toBe("withdrawn");
    expect(withdrawn.payload.cardId).toBe(
      "0190d8f0-0000-7000-8000-000000000101",
    );

    const commandRequest = decodeCommandRequest(
      await readFixture("withdraw_card_command.json"),
    );
    expect(commandRequest.command).toEqual({
      type: "withdraw_card",
      content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
    });

    const commandResponse = decodeCommandResponse(
      await readFixture("card_withdrawn_response.json"),
    );
    expect(commandResponse.result).toEqual({
      type: "card_withdrawn",
      content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
    });
  });
});

describe("card reply and read contract coverage", () => {
  test("card message fixtures decode typed fields and round-trip", async () => {
    const messageRaw = await readFixture("card_message.json");
    const message = decodeCardMessage(messageRaw);
    expect(message).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000104",
      cardId: "0190d8f0-0000-7000-8000-000000000101",
      author: "host",
      body: "Retrying with the other provider.",
      createdAt: "2026-12-16T16:51:00.000Z",
    });
    expect(encodeCardMessage(message)).toBe(messageRaw);

    const responseRaw = await readFixture("card_messages_response.json");
    const response = decodeCardMessagesResponse(responseRaw);
    expect(response.hasMore).toBe(false);
    expect(response.messages).toEqual([message]);
    expect(encodeCardMessagesResponse(response)).toBe(responseRaw);
  });

  test("reply_to_card and mark_card_read commands and results decode typed fields", async () => {
    const replyCommand = decodeCommandRequest(
      await readFixture("reply_to_card_command.json"),
    );
    expect(replyCommand.command).toEqual({
      type: "reply_to_card",
      content: {
        cardId: "0190d8f0-0000-7000-8000-000000000101",
        body: "Retrying with the other provider.",
      },
    });
    const replyResult = decodeCommandResponse(
      await readFixture("card_replied_response.json"),
    );
    expect(replyResult.result).toEqual({
      type: "card_replied",
      content: {
        cardId: "0190d8f0-0000-7000-8000-000000000101",
        messageId: "0190d8f0-0000-7000-8000-000000000104",
      },
    });

    const readCommand = decodeCommandRequest(
      await readFixture("mark_card_read_command.json"),
    );
    expect(readCommand.command).toEqual({
      type: "mark_card_read",
      content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
    });
    const readResult = decodeCommandResponse(
      await readFixture("card_read_response.json"),
    );
    expect(readResult.result).toEqual({
      type: "card_read",
      content: { cardId: "0190d8f0-0000-7000-8000-000000000101" },
    });
  });

  test("card_replied and card_read event payloads stay compact", async () => {
    const repliedRaw = await readFixture("card_replied_event.json");
    const replied = decodeCardRepliedEvent(repliedRaw);
    expect(replied.type).toBe("card_replied");
    expect(replied.payload).toEqual({
      cardId: "0190d8f0-0000-7000-8000-000000000101",
      messageId: "0190d8f0-0000-7000-8000-000000000104",
      status: "open",
    });
    expect(encodeCardRepliedEvent(replied)).toBe(repliedRaw);

    const readRaw = await readFixture("card_read_event.json");
    const read = decodeCardReadEvent(readRaw);
    expect(read.type).toBe("card_read");
    expect(read.payload).toEqual({
      cardId: "0190d8f0-0000-7000-8000-000000000101",
      status: "open",
    });
    expect(encodeCardReadEvent(read)).toBe(readRaw);

    for (const raw of [repliedRaw, readRaw]) {
      const parsed = JSON.parse(raw) as { payload: Record<string, unknown> };
      for (const forbidden of ["body", "thread", "evidence", "author"]) {
        expect(parsed.payload).not.toHaveProperty(forbidden);
      }
    }
  });

  test("wake_card_replied decodes typed wake payload variant without thread bodies", async () => {
    const raw = await readFixture("wake_card_replied.json");
    const wake = decodeWake(raw);
    expect(wake.kind).toBe("card_replied");
    expect(wake.payload).toEqual({
      type: "card_replied",
      content: {
        cardId: "0190d8f0-0000-7000-8000-000000000101",
        messageId: "0190d8f0-0000-7000-8000-000000000104",
        author: "host",
      },
    });
    expect(encodeWake(wake)).toBe(raw);
    const parsed = JSON.parse(raw) as {
      payload: { content: Record<string, unknown> };
    };
    expect(parsed.payload.content.author).toBe("host");
    for (const forbidden of ["body", "thread", "evidence"]) {
      expect(parsed.payload.content).not.toHaveProperty(forbidden);
    }
  });
});

describe("session event contract coverage", () => {
  test("SessionEvent encodes adjacent type/content with camelCase fields", () => {
    const started = decodeSessionEvent({
      type: "tool_call_started",
      content: {
        toolCallId: "0190d8f0-0000-7000-8000-000000000401",
        toolName: "read",
        argumentsJson: '{"path":"README.md"}',
        origin: "built_in",
      },
    });
    const encoded = encodeSessionEvent(started);
    const encodedObject = JSON.parse(encoded) as {
      type: string;
      content: Record<string, unknown>;
    };
    expect(Object.keys(encodedObject).sort()).toEqual(["content", "type"]);
    expect(encodedObject.type).toBe("tool_call_started");
    expect(Object.keys(encodedObject.content).sort()).toEqual([
      "argumentsJson",
      "origin",
      "toolCallId",
      "toolName",
    ]);
    expect(encodedObject.content.toolCallId).toBe(
      "0190d8f0-0000-7000-8000-000000000401",
    );
    expect(encoded).not.toContain("tool_call_id");
    expect(encoded).not.toContain("arguments_json");
    expect(decodeSessionEvent(encoded)).toEqual(started);

    const assistant = decodeSessionEvent({
      type: "assistant_message",
      content: {
        messageId: "0190d8f0-0000-7000-8000-000000000302",
        blocks: [
          { type: "text", content: { text: "hello" } },
          { type: "thinking", content: { thinking: "hmm" } },
        ],
        stopReason: "stop",
      },
    });
    const assistantEncoded = JSON.parse(encodeSessionEvent(assistant)) as {
      type: string;
      content: {
        messageId: string;
        stopReason: string;
        blocks: Record<string, unknown>[];
      };
    };
    expect(assistantEncoded.type).toBe("assistant_message");
    expect(Object.keys(assistantEncoded.content).sort()).toEqual([
      "blocks",
      "messageId",
      "stopReason",
    ]);
    expect(assistantEncoded.content.messageId).toBe(
      "0190d8f0-0000-7000-8000-000000000302",
    );
    expect(assistantEncoded.content.stopReason).toBe("stop");
    expect(assistantEncoded.content.blocks).toEqual([
      { content: { text: "hello" }, type: "text" },
      { content: { thinking: "hmm" }, type: "thinking" },
    ]);
    expect(decodeSessionEvent(encodeSessionEvent(assistant))).toEqual(
      assistant,
    );
  });

  test("all persisted, live-only, and snapshot tags decode and round-trip", () => {
    const cases: readonly {
      type: string;
      content: Record<string, unknown>;
    }[] = [
      {
        type: "user_message",
        content: {
          messageId: "0190d8f0-0000-7000-8000-000000000301",
          text: "Summarize",
          steering: false,
        },
      },
      {
        type: "assistant_message",
        content: {
          messageId: "0190d8f0-0000-7000-8000-000000000302",
          blocks: [],
          stopReason: "stop",
        },
      },
      {
        type: "tool_call_started",
        content: {
          toolCallId: "0190d8f0-0000-7000-8000-000000000401",
          toolName: "read",
          argumentsJson: "{}",
          origin: "built_in",
        },
      },
      {
        type: "tool_call_finished",
        content: {
          toolCallId: "0190d8f0-0000-7000-8000-000000000401",
          toolName: "read",
          isError: false,
          resultJson: "{}",
          truncated: false,
        },
      },
      {
        type: "turn_failed",
        content: { stopReason: "error" },
      },
      {
        type: "context_compacted",
        content: {},
      },
      {
        type: "model_changed",
        content: { provider: "deepseek", modelId: "deepseek-v4-flash" },
      },
      {
        type: "notice",
        content: { level: "warning", message: "Careful." },
      },
      {
        type: "assistant_delta",
        content: {
          messageId: "0190d8f0-0000-7000-8000-000000000601",
          delta: "The test ",
        },
      },
      {
        type: "thinking_delta",
        content: {
          messageId: "0190d8f0-0000-7000-8000-000000000602",
          delta: "Check the contract ",
        },
      },
      {
        type: "steering_updated",
        content: {
          queuedSteering: 0,
          queuedFollowUp: 2,
          liveSteered: 1,
        },
      },
      {
        type: "session_status",
        content: { state: "busy" },
      },
      {
        type: "session_snapshot",
        content: { state: "idle", pendingTools: [] },
      },
      {
        type: "process_exited",
        content: { exitCode: 7 },
      },
      {
        type: "process_exited",
        content: {},
      },
    ];

    for (const { type, content } of cases) {
      const decoded = decodeSessionEvent({ type, content });
      expect(decoded).toEqual({ type, content });
      expect(decodeSessionEvent(encodeSessionEvent(decoded))).toEqual(decoded);
    }
  });

  test("model_changed round-trips with and without thinkingLevel", () => {
    const withoutThinking = decodeSessionEvent({
      type: "model_changed",
      content: { provider: "deepseek", modelId: "deepseek-v4-flash" },
    });
    expect(withoutThinking).toEqual({
      type: "model_changed",
      content: { provider: "deepseek", modelId: "deepseek-v4-flash" },
    });
    const withoutThinkingEncoded = encodeSessionEvent(withoutThinking);
    expect(withoutThinkingEncoded).toBe(
      '{"content":{"modelId":"deepseek-v4-flash","provider":"deepseek"},"type":"model_changed"}\n',
    );
    expect(withoutThinkingEncoded).not.toContain("thinkingLevel");
    expect(decodeSessionEvent(withoutThinkingEncoded)).toEqual(
      withoutThinking,
    );

    const withThinking = decodeSessionEvent({
      type: "model_changed",
      content: {
        provider: "deepseek",
        modelId: "deepseek-v4-flash",
        thinkingLevel: "low",
      },
    });
    expect(withThinking).toEqual({
      type: "model_changed",
      content: {
        provider: "deepseek",
        modelId: "deepseek-v4-flash",
        thinkingLevel: "low",
      },
    });
    const withThinkingEncoded = encodeSessionEvent(withThinking);
    expect(withThinkingEncoded).toBe(
      '{"content":{"modelId":"deepseek-v4-flash","provider":"deepseek","thinkingLevel":"low"},"type":"model_changed"}\n',
    );
    expect(decodeSessionEvent(withThinkingEncoded)).toEqual(withThinking);
  });

  test("optional usage and token fields stay absent unless explicitly present", async () => {
    const withoutUsage = decodeSessionEvent(
      await readFixture("session_assistant_message_without_usage.json"),
    );
    expect(withoutUsage.type).toBe("assistant_message");
    if (withoutUsage.type !== "assistant_message") {
      throw new Error("expected assistant_message");
    }
    expect(withoutUsage.content).not.toHaveProperty("usage");
    expect(withoutUsage.content.usage).toBeUndefined();
    expect(encodeSessionEvent(withoutUsage)).not.toContain('"usage"');

    const usageWithoutCost = decodeSessionEvent(
      await readFixture("session_assistant_message_usage_without_cost.json"),
    );
    expect(usageWithoutCost.type).toBe("assistant_message");
    if (usageWithoutCost.type !== "assistant_message") {
      throw new Error("expected assistant_message");
    }
    expect(usageWithoutCost.content.usage).toEqual({
      inputTokens: 100,
      outputTokens: 25,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 125,
    });
    expect(usageWithoutCost.content.usage).toHaveProperty(
      "cacheReadTokens",
      0,
    );
    for (const field of [
      "reasoningTokens",
      "contextTokens",
      "costInputUsd",
      "costOutputUsd",
      "costCacheReadUsd",
      "costCacheWriteUsd",
      "costTotalUsd",
    ]) {
      expect(usageWithoutCost.content.usage).not.toHaveProperty(field);
      expect(encodeSessionEvent(usageWithoutCost)).not.toContain(
        `"${field}"`,
      );
    }

    const fullUsage = decodeSessionEvent(
      await readFixture("session_assistant_message.json"),
    );
    expect(fullUsage.type).toBe("assistant_message");
    if (fullUsage.type !== "assistant_message") {
      throw new Error("expected assistant_message");
    }
    expect(fullUsage.content.usage).toEqual({
      inputTokens: 1200,
      outputTokens: 340,
      cacheReadTokens: 100,
      cacheWriteTokens: 50,
      totalTokens: 1690,
      reasoningTokens: 80,
      contextTokens: 2048,
      costInputUsd: 0.0012,
      costOutputUsd: 0.0034,
      costCacheReadUsd: 0.0001,
      costCacheWriteUsd: 0.0002,
      costTotalUsd: 0.0049,
    });

    const zeroUsage = {
      inputTokens: 0,
      outputTokens: 0,
      cacheReadTokens: 0,
      cacheWriteTokens: 0,
      totalTokens: 0,
      reasoningTokens: 0,
      contextTokens: 0,
      costInputUsd: 0,
      costOutputUsd: 0,
      costCacheReadUsd: 0,
      costCacheWriteUsd: 0,
      costTotalUsd: 0,
    };
    const zeroed = decodeSessionEvent({
      type: "assistant_message",
      content: {
        messageId: "0190d8f0-0000-7000-8000-000000000305",
        blocks: [],
        stopReason: "stop",
        usage: zeroUsage,
      },
    });
    expect(zeroed.type).toBe("assistant_message");
    if (zeroed.type !== "assistant_message") {
      throw new Error("expected assistant_message");
    }
    expect(zeroed.content.usage).toEqual(zeroUsage);
    const zeroedEncoded = encodeSessionEvent(zeroed);
    for (const field of Object.keys(zeroUsage)) {
      expect(zeroedEncoded).toContain(`"${field}":0`);
    }
    expect(decodeSessionEvent(zeroedEncoded)).toEqual(zeroed);

    const compactedMinimal = decodeSessionEvent(
      await readFixture("session_context_compacted_minimal.json"),
    );
    expect(compactedMinimal).toEqual({ type: "context_compacted", content: {} });
    expect(encodeSessionEvent(compactedMinimal)).toBe(
      '{"content":{},"type":"context_compacted"}\n',
    );

    const turnFailedMinimal = decodeSessionEvent(
      await readFixture("session_turn_failed_minimal.json"),
    );
    expect(turnFailedMinimal).toEqual({
      type: "turn_failed",
      content: { stopReason: "error" },
    });
    expect(encodeSessionEvent(turnFailedMinimal)).toBe(
      '{"content":{"stopReason":"error"},"type":"turn_failed"}\n',
    );

    const processExitedMinimal = decodeSessionEvent(
      await readFixture("session_process_exited_without_exit_code.json"),
    );
    expect(processExitedMinimal).toEqual({
      type: "process_exited",
      content: {},
    });
    expect(encodeSessionEvent(processExitedMinimal)).toBe(
      '{"content":{},"type":"process_exited"}\n',
    );
  });

  test("truncation markers parse as typed JSON and tool_call_finished preserves the flag", async () => {
    const startedTruncated = decodeSessionEvent(
      await readFixture("session_tool_call_started_truncated.json"),
    );
    expect(startedTruncated.type).toBe("tool_call_started");
    if (startedTruncated.type !== "tool_call_started") {
      throw new Error("expected tool_call_started");
    }
    expect(JSON.parse(startedTruncated.content.argumentsJson)).toEqual({
      truncated: true,
      limitBytes: 262144,
      originalBytes: 524288,
    });
    expect(
      decodeSessionTruncationMarker(startedTruncated.content.argumentsJson),
    ).toEqual({
      truncated: true,
      limitBytes: 262144,
      originalBytes: 524288,
    });

    const startedPlain = decodeSessionEvent(
      await readFixture("session_tool_call_started.json"),
    );
    expect(startedPlain.type).toBe("tool_call_started");
    if (startedPlain.type !== "tool_call_started") {
      throw new Error("expected tool_call_started");
    }
    expect(JSON.parse(startedPlain.content.argumentsJson)).toEqual({
      path: "crates/tessik-contract/src/lib.rs",
    });
    expect(JSON.parse(startedPlain.content.argumentsJson)).not.toHaveProperty(
      "truncated",
    );

    const finishedTruncated = decodeSessionEvent(
      await readFixture("session_tool_call_finished_truncated.json"),
    );
    expect(finishedTruncated.type).toBe("tool_call_finished");
    if (finishedTruncated.type !== "tool_call_finished") {
      throw new Error("expected tool_call_finished");
    }
    expect(finishedTruncated.content.truncated).toBe(true);
    expect(JSON.parse(finishedTruncated.content.resultJson)).toEqual({
      truncated: true,
      limitBytes: 262144,
      originalBytes: 1048576,
    });
    expect(
      decodeSessionTruncationMarker(finishedTruncated.content.resultJson),
    ).toEqual({
      truncated: true,
      limitBytes: 262144,
      originalBytes: 1048576,
    });

    const finishedPlain = decodeSessionEvent(
      await readFixture("session_tool_call_finished.json"),
    );
    expect(finishedPlain.type).toBe("tool_call_finished");
    if (finishedPlain.type !== "tool_call_finished") {
      throw new Error("expected tool_call_finished");
    }
    expect(finishedPlain.content.truncated).toBe(false);
    expect(JSON.parse(finishedPlain.content.resultJson)).toEqual({
      bytes: 42,
      path: "README.md",
    });
  });

  test("Provider, ToolOrigin, NoticeLevel, and SessionStatusState wire values round-trip", () => {
    const providers: readonly [Provider, string][] = [
      [Provider.Deepseek, "deepseek"],
      [Provider.Zai, "zai"],
      [Provider.LocalJev, "local_jev"],
    ];
    for (const [value, wire] of providers) {
      expect(decodeProvider(JSON.stringify(wire))).toBe(value);
      expect(encodeProvider(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeProvider(JSON.stringify("future_provider"))).toThrow();

    const origins: readonly [ToolOrigin, string][] = [
      [ToolOrigin.BuiltIn, "built_in"],
      [ToolOrigin.Host, "host"],
    ];
    for (const [value, wire] of origins) {
      expect(decodeToolOrigin(JSON.stringify(wire))).toBe(value);
      expect(encodeToolOrigin(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeToolOrigin(JSON.stringify("future_origin"))).toThrow();

    const levels: readonly [NoticeLevel, string][] = [
      [NoticeLevel.Info, "info"],
      [NoticeLevel.Warning, "warning"],
      [NoticeLevel.Error, "error"],
    ];
    for (const [value, wire] of levels) {
      expect(decodeNoticeLevel(JSON.stringify(wire))).toBe(value);
      expect(encodeNoticeLevel(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeNoticeLevel(JSON.stringify("future_level"))).toThrow();

    const states: readonly [SessionStatusState, string][] = [
      [SessionStatusState.Idle, "idle"],
      [SessionStatusState.Busy, "busy"],
      [SessionStatusState.Compacting, "compacting"],
      [SessionStatusState.Exited, "exited"],
    ];
    for (const [value, wire] of states) {
      expect(decodeSessionStatusState(JSON.stringify(wire))).toBe(value);
      expect(encodeSessionStatusState(value)).toBe(
        `${JSON.stringify(wire)}\n`,
      );
    }
    expect(() =>
      decodeSessionStatusState(JSON.stringify("future_state")),
    ).toThrow();
  });

  test("SessionEvent rejects unknown tags and malformed content", () => {
    expect(() =>
      decodeSessionEvent({ type: "future_event", content: {} }),
    ).toThrow();
    expect(() => decodeSessionEvent({})).toThrow();
    expect(() => decodeSessionEvent({ type: 1, content: {} })).toThrow();
    expect(() => decodeSessionEvent({ type: "user_message" })).toThrow();
    expect(() =>
      decodeSessionEvent({
        type: "user_message",
        content: { messageId: "m", text: "t", steering: "no" },
      }),
    ).toThrow();
    expect(() =>
      decodeSessionEvent({
        type: "assistant_message",
        content: {
          messageId: "m",
          blocks: [{ type: "image", content: {} }],
          stopReason: "stop",
        },
      }),
    ).toThrow();
  });
});

describe("turn cutoff wire contract", () => {
  test("CutoffKind and TurnCutoffStatus wire values round-trip", () => {
    const kinds: readonly [CutoffKind, string][] = [
      [CutoffKind.AuthMissing, "auth_missing"],
      [CutoffKind.AuthRejected, "auth_rejected"],
      [CutoffKind.RateLimited, "rate_limited"],
      [CutoffKind.ContextOverflow, "context_overflow"],
      [CutoffKind.NetworkTransient, "network_transient"],
      [CutoffKind.Unknown, "unknown"],
    ];
    for (const [value, wire] of kinds) {
      expect(decodeCutoffKind(JSON.stringify(wire))).toBe(value);
      expect(encodeCutoffKind(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() => decodeCutoffKind(JSON.stringify("future_kind"))).toThrow();

    const statuses: readonly [TurnCutoffStatus, string][] = [
      [TurnCutoffStatus.Open, "open"],
      [TurnCutoffStatus.Resolved, "resolved"],
      [TurnCutoffStatus.Dismissed, "dismissed"],
    ];
    for (const [value, wire] of statuses) {
      expect(decodeTurnCutoffStatus(JSON.stringify(wire))).toBe(value);
      expect(encodeTurnCutoffStatus(value)).toBe(`${JSON.stringify(wire)}\n`);
    }
    expect(() =>
      decodeTurnCutoffStatus(JSON.stringify("future_status")),
    ).toThrow();
  });

  test("turn_cutoff fixture decodes the typed row", async () => {
    const raw = await readFixture("turn_cutoff.json");
    const cutoff = decodeTurnCutoff(raw);
    expect(cutoff).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000901",
      sessionId: "0190d8f0-0000-7000-8000-000000000902",
      projectId: "0190d8f0-0000-7000-8000-000000000003",
      taskId: "0190d8f0-0000-7000-8000-000000000004",
      droneId: null,
      kind: CutoffKind.RateLimited,
      stopReason: "error",
      errorStatus: 429,
      errorId: 524288,
      retryable: true,
      failedMessageId: "0190d8f0-0000-7000-8000-000000000911",
      cardId: "0190d8f0-0000-7000-8000-000000000913",
      status: TurnCutoffStatus.Open,
      createdAt: "2026-12-16T16:56:00.000Z",
      resolvedAt: null,
    });
    expect(encodeTurnCutoff(cutoff)).toBe(raw);
  });

  test("turn cutoff event fixtures decode compact typed payloads", async () => {
    const opened = decodeTurnCutoffOpenedEvent(
      await readFixture("turn_cutoff_opened_event.json"),
    );
    expect(opened.seq).toBe(8);
    expect(opened.type).toBe("turn_cutoff_opened");
    expect(opened.payload).toEqual({
      cutoffId: "0190d8f0-0000-7000-8000-000000000901",
      sessionId: "0190d8f0-0000-7000-8000-000000000902",
      kind: CutoffKind.RateLimited,
      status: TurnCutoffStatus.Open,
      stopReason: "error",
      errorStatus: 429,
      errorId: 524288,
      retryable: true,
      failedMessageId: "0190d8f0-0000-7000-8000-000000000911",
      cardId: "0190d8f0-0000-7000-8000-000000000913",
    });
    expect(opened.payload).not.toHaveProperty("errorMessage");

    const resolved = decodeTurnCutoffResolvedEvent(
      await readFixture("turn_cutoff_resolved_event.json"),
    );
    expect(resolved.seq).toBe(9);
    expect(resolved.type).toBe("turn_cutoff_resolved");
    expect(resolved.payload).toEqual({
      cutoffId: "0190d8f0-0000-7000-8000-000000000901",
      sessionId: "0190d8f0-0000-7000-8000-000000000902",
      kind: CutoffKind.RateLimited,
      status: TurnCutoffStatus.Resolved,
    });

    const dismissed = decodeTurnCutoffDismissedEvent(
      await readFixture("turn_cutoff_dismissed_event.json"),
    );
    expect(dismissed.seq).toBe(10);
    expect(dismissed.type).toBe("turn_cutoff_dismissed");
    expect(dismissed.payload).toEqual({
      cutoffId: "0190d8f0-0000-7000-8000-000000000901",
      sessionId: "0190d8f0-0000-7000-8000-000000000902",
      kind: CutoffKind.RateLimited,
      status: TurnCutoffStatus.Dismissed,
    });
  });

  test("SessionSnapshot exposes derived pause state and open cutoff", async () => {
    const cutoff = decodeTurnCutoff(await readFixture("turn_cutoff.json"));
    const paused = {
      id: "0190d8f0-0000-7000-8000-000000000902",
      kind: SessionKind.Drone,
      openCutoff: cutoff,
      paused: true,
    };
    const decodedPaused = decodeSessionSnapshot(paused);
    expect(decodedPaused).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000902",
      kind: SessionKind.Drone,
      paused: true,
      openCutoff: cutoff,
    });
    expect(JSON.parse(encodeSessionSnapshot(decodedPaused))).toEqual(paused);

    const idle = {
      id: "0190d8f0-0000-7000-8000-000000000903",
      kind: SessionKind.Mind,
      openCutoff: null,
      paused: false,
    };
    const decodedIdle = decodeSessionSnapshot(idle);
    expect(decodedIdle).toEqual({
      id: "0190d8f0-0000-7000-8000-000000000903",
      kind: SessionKind.Mind,
      paused: false,
      openCutoff: null,
    });
    expect(JSON.parse(encodeSessionSnapshot(decodedIdle))).toEqual(idle);
  });
});
