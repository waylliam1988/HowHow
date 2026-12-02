import type * as contracts from '../ui/contracts.js';
import type { Checked } from '../ui/validation.js';

export type JsonValue = string | number | boolean | null | JsonValue[] | { [key: string]: JsonValue | undefined };

export type Session = Checked<typeof contracts.session>;
export type SessionList = Checked<typeof contracts.sessionList>;
export type SessionSummary = Checked<typeof contracts.summary>;
export type SessionAction = Checked<typeof contracts.sessionAction>;
export type NavigationAction = Checked<typeof contracts.navigationAction>;
export type Navigation = Checked<typeof contracts.navigation>;
export type Run = Checked<typeof contracts.run>;
export type Message = Checked<typeof contracts.message>;
export type Block = Checked<typeof contracts.block>;
export type ToolBlock = Checked<typeof contracts.toolBlock>;
export type Command = Checked<typeof contracts.command>;
export type Decision = Checked<typeof contracts.decision>;
export type Connection = Checked<typeof contracts.connection>;
export type Capability = Checked<typeof contracts.capability>;
export type Selection = Checked<typeof contracts.selection>;
export type Reasoning = Checked<typeof contracts.reasoning>;
export type Model = Checked<typeof contracts.model>;
export type Profile = Checked<typeof contracts.profile>;
export type Settings = Checked<typeof contracts.settings>;
export type Budget = Checked<typeof contracts.budget>;
export type Draft = Checked<typeof contracts.draft>;
export type Attachment = Checked<typeof contracts.attachment>;
export type QueuedInput = Checked<typeof contracts.queueItem>;
export type FileEntry = Checked<typeof contracts.fileEntry>;
export type FilePreview = Checked<typeof contracts.filePreview>;
export type FileRead = Checked<typeof contracts.fileRead>;
export type SearchResult = Checked<typeof contracts.searchResult>;
export type FileDiff = Checked<typeof contracts.fileDiff>;
export type Changes = Checked<typeof contracts.changes>;
export type PickerOperation = Checked<typeof contracts.pickerOperation>;
export type Trajectory = Checked<typeof contracts.trajectory>;
export type Progress = Checked<typeof contracts.progress>;
export type OutputPage = Checked<typeof contracts.outputPage>;
export type Permission = Checked<typeof contracts.permission>;

export type TurnOutline = NonNullable<Session['turn_outline']>;
export type SessionStatus = SessionSummary['status'];
export type TrajectoryRow = Trajectory['requests'][number];
export type TrajectoryEvent = Trajectory['standalone'][number];

export type Performance = Checked<typeof contracts.performance>;
