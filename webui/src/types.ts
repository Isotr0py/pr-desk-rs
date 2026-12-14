export type PrStatus = 'pending' | 'reviewed' | 'rejected';

export interface Bootstrap {
  language: string;
  active_profile: string;
  profiles: string[];
  total: number;
  rate_limit: number | null;
  gh_refreshing: boolean;
  sync_inflight: boolean;
  assigned_sync_inflight: boolean;
  kimi_enabled: boolean;
  version: string;
  repos_count: number;
  sync_enabled: boolean;
}

export interface Assignee {
  login?: string;
  name?: string;
  avatar_url?: string;
}

export type FlexibleList = string | Array<string | Assignee> | null;

export interface PrKey {
  repo: string;
  number: number;
}

export interface PrRow extends PrKey {
  title: string;
  author: string;
  url: string;
  status: PrStatus | string;
  tags: string[] | string;
  role: string;
  on_board: boolean | number | null;
  priority: number;
  pinned: boolean | number | null;
  ci_status: string | null;
  review_decision: string | null;
  turn: string;
  updated_at: string;
  source: string;
  author_orgs: FlexibleList;
  assignees: FlexibleList;
  score?: number | null;
  size_label: string;
  additions: number;
  deletions: number;
  importance_score?: number | null;
  head_sha: string;
}

export interface ConversationItem {
  kind: string;
  author: string;
  time: string;
  text: string;
}

export interface CheckRun {
  name?: string;
  title?: string;
  state?: string;
  status?: string;
  conclusion?: string;
  url?: string;
  details_url?: string;
  [key: string]: unknown;
}

export interface PrFile {
  path: string;
  adds: number;
  dels: number;
}

export interface ReviewDimension {
  0: string;
  1: number;
}

export interface ReviewComment {
  severity: string;
  category: string;
  location: string;
  content: string;
}

export interface Review {
  has: boolean;
  score: number;
  dimensions: Array<[string, number] | { label: string; score: number }>;
  summary: string;
  size_line: string;
  flagged: string[];
  reviewed_at: string;
  comments: ReviewComment[];
  head_sha: string;
  scoring_version: string;
}

export interface ImportanceFactor {
  group: string;
  label: string;
  label_key: string;
  points: number;
  max_points: number;
  evidence: string;
  rule_evidence: string;
}

export interface Importance {
  score: number;
  factors: ImportanceFactor[];
  method: string;
  version: string;
  updated_at: string;
}

export interface PrDetail extends PrKey {
  title: string;
  author: string;
  url: string;
  state: string;
  ci: string;
  updated: string;
  updated_at: string;
  priority: number;
  pinned: boolean;
  on_board: boolean;
  convo: ConversationItem[];
  checks: CheckRun[];
  files: PrFile[];
  importance: Importance;
  review: Review;
  review_status: string;
  review_progress: string;
  review_log: string[];
  head_sha: string;
  has_diff: boolean;
}

export interface DiffLine {
  kind: 'add' | 'del' | 'hunk' | 'meta' | 'ctx';
  text: string;
  number: string | number | null;
}

export interface DiffChunk {
  path: string;
  offset: number;
  limit: number;
  total: number;
  head_sha: string;
  lines: DiffLine[];
}

export interface PrChanges {
  pinned?: boolean;
  on_board?: boolean;
  priority?: number;
  status?: PrStatus;
}

export interface InboxRow {
  id: string | number;
  repo: string;
  title: string;
  state: string;
  kind: string;
  reason: string;
  updated_at: string;
  unread: boolean;
  url: string;
  added: boolean;
}

export interface InboxPage {
  rows: InboxRow[];
  has_more: boolean;
  page: number;
  loading: boolean;
  all: boolean;
}

export type ServerEventType =
  | 'rows_changed'
  | 'pr_changed'
  | 'inbox_changed'
  | 'review_progress'
  | 'review_done'
  | 'review_failed'
  | 'operation_status'
  | 'bootstrap_changed'
  | 'profile_changed'
  | 'resync';

export interface ServerEvent {
  seq?: number;
  type: ServerEventType | string;
  repo?: string;
  number?: number;
  head_sha?: string;
  text?: string;
  status?: string;
  log?: string[];
}

export type DetailTab = 'overview' | 'review' | 'conversation' | 'checks' | 'files' | 'kimi';

export interface ToastMessage {
  id: number;
  tone: 'info' | 'success' | 'error';
  title: string;
  message?: string;
}
