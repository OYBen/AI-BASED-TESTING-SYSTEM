import { createHash } from 'node:crypto';

import { HttpError } from './backends.mjs';

export const fixtureSource = 'tapd-synthetic';
const outcomes = new Set(['passed', 'failed', 'inconclusive']);
const simpleId = (value) => typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$/.test(value);
const recordId = (value) => Number.isSafeInteger(value) && value > 0;
const reference = (value) => typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9._:/-]{0,119}$/.test(value);

function sameDelivery(left, right) {
  return ['id', 'event_id', 'task_id', 'project_id', 'channel', 'destination_ref']
    .every((field) => left[field] === right[field]);
}

function receiptFor(operationId, observed) {
  if (observed?.operation_id !== operationId) {
    return { state: 'unknown', detail: 'no authoritative fixture receipt', external_reference: null };
  }
  if (observed.state === 'delivered' && reference(observed.external_reference)) {
    return { state: 'delivered', detail: 'fixture provider confirmed the operation', external_reference: observed.external_reference };
  }
  if (observed.state === 'failed' && observed.committed === false) {
    return { state: 'failed', detail: 'fixture provider confirmed the operation did not apply', external_reference: null };
  }
  return { state: 'unknown', detail: 'fixture provider has not confirmed the operation', external_reference: null };
}

export class BusinessFixtureAdapter {
  #binding;
  #coordinator;
  #provider;
  #now;

  constructor({ binding, coordinator, provider, now = () => Math.floor(Date.now() / 1000) }) {
    const { project_id, tapd_workspace_id, document_folder_id, panel_id, namespace } = binding;
    if (![project_id, tapd_workspace_id, document_folder_id, panel_id, namespace].every(simpleId)) {
      throw new Error('Invalid fixture project binding');
    }
    this.#binding = Object.freeze({ project_id, tapd_workspace_id, document_folder_id, panel_id, namespace });
    this.#coordinator = coordinator;
    this.#provider = provider;
    this.#now = now;
  }

  async importStory(storyId) {
    if (!simpleId(storyId)) throw new Error('Invalid synthetic TAPD story ID');
    const { project_id, tapd_workspace_id } = this.#binding;
    const story = await this.#provider.readStory(tapd_workspace_id, storyId);
    const title = typeof story?.title === 'string' ? story.title.trim() : '';
    if (story?.synthetic !== true || story.story_id !== storyId || story.workspace_id !== tapd_workspace_id
      || !title || Buffer.byteLength(title, 'utf8') > 256 || /[\u0000-\u001f\u007f]/u.test(title)) {
      throw new Error('Synthetic story does not match the authorized workspace and ID');
    }
    const input = {
      project_id,
      source: fixtureSource,
      external_id: this.#storyRef(storyId),
      objective: `Synthetic TAPD story ${storyId}: ${title}`,
      role_id: 'test-worker',
    };
    const task = await this.#coordinator.intake(input);
    if (!recordId(task?.id) || task.project_id !== project_id || task.role_id !== 'test-worker'
      || task.objective !== input.objective) {
      throw new Error('Invalid coordinator intake receipt');
    }
    return task;
  }

  // The caller obtains this frozen report through an authorized read path.
  // Delivery workers re-read the immutable copy using their own fenced claim.
  async registerReport(snapshot) {
    const storyId = this.#checkReport(snapshot);
    const deliveries = [];
    for (const destination of this.#destinations(storyId)) {
      const delivery = await this.#coordinator.enqueue(snapshot.outbox_event_id, destination);
      this.#checkDelivery(delivery, snapshot, destination);
      deliveries.push(delivery);
    }
    return deliveries;
  }

  async dispatchQueue(channel, { after = 0, limit = 50 } = {}) {
    if (!['dingtalk', 'tapd'].includes(channel) || !Number.isSafeInteger(after) || after < 0
      || !Number.isSafeInteger(limit) || limit < 1 || limit > 100) {
      throw new Error('Invalid fixture delivery queue page');
    }
    const queue = await this.#coordinator.queue(channel, after, limit);
    const results = [];
    for (const entry of queue) {
      if (this.#destinationKind(entry) && entry.channel === channel && ['pending', 'failed'].includes(entry.state)) {
        results.push(await this.#dispatch(entry));
      }
    }
    return { next_after: queue.at(-1)?.id ?? after, results };
  }

  async reconcileDelivery(id) {
    if (!recordId(id)) throw new Error('Invalid delivery ID');
    const entry = await this.#coordinator.read(id);
    const kind = this.#destinationKind(entry);
    if (!kind || entry.id !== id) throw new Error('Delivery is outside the fixture binding');
    if (entry.state !== 'unknown') return { state: entry.state, reconciled: false };

    const operationId = this.#operationId(entry);
    let observed;
    try {
      observed = await this.#provider.lookup(kind, operationId);
    } catch {
      // A transport error or a missing record cannot prove that a write did not apply.
      return { state: 'unknown', operation_id: operationId, reconciled: false };
    }
    const receipt = receiptFor(operationId, observed);
    if (receipt.state === 'unknown') return { state: 'unknown', operation_id: operationId, reconciled: false };
    const updated = await this.#coordinator.reconcile(id, this.#coordinatorReceipt(entry, receipt));
    return { state: updated.state, operation_id: operationId, reconciled: true };
  }

  async #dispatch(entry) {
    const kind = this.#destinationKind(entry);
    let docReference;
    if (kind !== 'document') {
      const document = this.#destinations()[0];
      const prerequisite = await this.#coordinator.enqueue(entry.event_id, document);
      this.#checkDelivery(prerequisite, {
        outbox_event_id: entry.event_id, source_task_id: entry.task_id,
      }, document);
      if (prerequisite.state !== 'delivered' || !reference(prerequisite.external_reference)) {
        return { id: entry.id, state: 'waiting_document' };
      }
      docReference = prerequisite.external_reference;
    }

    let claim;
    try {
      claim = await this.#coordinator.claim(entry.id, entry.channel);
    } catch (error) {
      if (error instanceof HttpError && error.status === 409) return { id: entry.id, state: 'claim_changed' };
      throw error;
    }
    if (!sameDelivery(entry, claim) || claim.state !== 'dispatching'
      || !recordId(claim.generation) || !recordId(claim.deadline)) {
      throw new Error('Coordinator did not return a valid delivery grant');
    }

    let payload;
    try {
      const snapshot = await this.#coordinator.claimedReport(claim);
      const storyId = this.#checkReport(snapshot);
      const destination = this.#destinations(storyId).find((candidate) => candidate.destination_ref === claim.destination_ref);
      if (!destination) throw new Error('Report destination does not match its story');
      this.#checkDelivery(claim, snapshot, destination);
      payload = this.#payload(kind, snapshot, storyId, docReference);
    } catch {
      const receipt = { state: 'failed', detail: 'frozen fixture report was unavailable or did not match delivery scope', external_reference: null };
      const updated = await this.#coordinator.report(claim.id, this.#coordinatorReceipt(claim, receipt));
      return { id: claim.id, state: updated.state };
    }
    if (claim.deadline <= this.#now()) return { id: claim.id, state: 'awaiting_claim_expiry' };

    const operationId = this.#operationId(claim);
    let observed;
    try {
      observed = await this.#provider.write(kind, operationId, payload);
    } catch {
      // In particular a lost response can follow a committed write.
      observed = null;
    }
    const result = await this.#coordinator.report(claim.id, this.#coordinatorReceipt(claim, receiptFor(operationId, observed)));
    return { id: claim.id, state: result.state, operation_id: operationId };
  }

  #storyRef(storyId) {
    return `tapd:story:${this.#binding.tapd_workspace_id}:${storyId}`;
  }

  #storyFrom(ref) {
    const prefix = `tapd:story:${this.#binding.tapd_workspace_id}:`;
    if (typeof ref !== 'string' || !ref.startsWith(prefix)) return null;
    const storyId = ref.slice(prefix.length);
    return simpleId(storyId) ? storyId : null;
  }

  #destinations(storyId) {
    const destinations = [
      { channel: 'dingtalk', destination_ref: `document:${this.#binding.document_folder_id}` },
      { channel: 'dingtalk', destination_ref: `panel:${this.#binding.panel_id}` },
    ];
    if (storyId) destinations.push({ channel: 'tapd', destination_ref: this.#storyRef(storyId) });
    return destinations;
  }

  #destinationKind(entry) {
    if (entry?.project_id !== this.#binding.project_id || !recordId(entry.id)
      || !recordId(entry.event_id) || !recordId(entry.task_id)) return null;
    const [document, panel] = this.#destinations();
    if (entry.channel === 'dingtalk' && entry.destination_ref === document.destination_ref) return 'document';
    if (entry.channel === 'dingtalk' && entry.destination_ref === panel.destination_ref) return 'panel';
    if (entry.channel === 'tapd' && this.#storyFrom(entry.destination_ref)) return 'tapd';
    return null;
  }

  #checkDelivery(entry, snapshot, destination) {
    if (!this.#destinationKind(entry) || entry.event_id !== snapshot.outbox_event_id
      || entry.task_id !== snapshot.source_task_id || entry.channel !== destination.channel
      || entry.destination_ref !== destination.destination_ref) {
      throw new Error('Coordinator delivery is outside the requested report destination');
    }
  }

  #checkReport(snapshot) {
    const storyId = this.#storyFrom(snapshot?.source_external_id);
    const grouped = snapshot?.schema_version === 2 && snapshot.report_type === 'group_demand'
      && recordId(snapshot.plan_version) && Array.isArray(snapshot.items) && snapshot.items.length > 0
      && snapshot.items.every((item) => simpleId(item?.item_key)
        && recordId(item.review?.worker?.attempt_id) && recordId(item.review?.auditor?.attempt_id));
    if (!storyId || snapshot.source !== fixtureSource || snapshot.project_id !== this.#binding.project_id
      || (snapshot.schema_version !== 1 && !grouped) || !outcomes.has(snapshot.business_outcome)
      || ![snapshot.report_id, snapshot.outbox_event_id, snapshot.source_task_id, snapshot.accepted_at].every(recordId)) {
      throw new Error('Frozen report is outside the synthetic TAPD project binding');
    }
    return storyId;
  }

  #payload(kind, snapshot, storyId, docReference) {
    const grouped = snapshot.schema_version === 2;
    const summary = {
      report_id: snapshot.report_id, task_id: snapshot.source_task_id,
      business_outcome: snapshot.business_outcome, accepted_at: snapshot.accepted_at,
    };
    if (grouped) summary.plan_version = snapshot.plan_version;
    if (kind === 'document') {
      return {
        folder_id: this.#binding.document_folder_id, title: `Synthetic test report ${snapshot.report_id}`,
        summary, story_id: storyId, evidence: grouped ? {
          items: snapshot.items.map(({ item_key, review }) => ({
            item_key, worker_attempt_id: review.worker.attempt_id, auditor_attempt_id: review.auditor.attempt_id,
          })),
        } : {
          worker_attempt_id: recordId(snapshot.worker?.attempt_id) ? snapshot.worker.attempt_id : null,
          auditor_attempt_id: recordId(snapshot.auditor?.attempt_id) ? snapshot.auditor.attempt_id : null,
        },
      };
    }
    if (kind === 'panel') {
      return {
        panel_id: this.#binding.panel_id,
        row_key: grouped ? `demand-report:${snapshot.report_id}:${snapshot.plan_version}` : `report:${snapshot.report_id}`,
        ...summary, story_id: storyId, document_reference: docReference,
      };
    }
    return {
      workspace_id: this.#binding.tapd_workspace_id, story_id: storyId,
      ...summary, document_reference: docReference,
    };
  }

  #operationId(entry) {
    return createHash('sha256').update(JSON.stringify([
      'business-fixture-v1', this.#binding.namespace, entry.project_id, entry.event_id,
      entry.channel, entry.destination_ref,
    ])).digest('hex');
  }

  #coordinatorReceipt(entry, receipt) {
    return { channel: entry.channel, generation: entry.generation, ...receipt };
  }
}
