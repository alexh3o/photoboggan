// Pure planning and calendar/timezone math for editing and shifting shooting dates.
// Zero DOM or Tauri imports so it can be unit-tested directly with Node.

/**
 * Parses `"YYYY-MM-DD HH:MM:SS"` (or `:` / `T` variants) into `{ year, month, day, hour, minute, second }`, or `null`.
 */
export function parseLocalDateTime(text) {
  const match = /^(\d{4})[-:](\d{2})[-:](\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2}))?)?$/.exec(String(text || '').trim());
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const hour = Number(match[4] ?? 0);
  const minute = Number(match[5] ?? 0);
  const second = Number(match[6] ?? 0);
  if (year < 1000 || month < 1 || month > 12 || day < 1 || day > 31 || hour > 23 || minute > 59 || second > 59) return null;
  const probe = new Date(Date.UTC(year, month - 1, day));
  if (probe.getUTCFullYear() !== year || probe.getUTCMonth() !== month - 1 || probe.getUTCDate() !== day) return null;
  return { year, month, day, hour, minute, second };
}

const pad2 = n => String(n).padStart(2, '0');

export function formatLocalDateTime(parts) {
  if (!parts) return '';
  return `${String(parts.year).padStart(4, '0')}-${pad2(parts.month)}-${pad2(parts.day)} ${pad2(parts.hour)}:${pad2(parts.minute)}:${pad2(parts.second)}`;
}

/**
 * Parses `"Z"`, `"+02:00"`, `"-05:00"`, `"+0200"` into signed minutes (`-720..=+840`), or `null`.
 */
export function parseOffsetMinutes(raw) {
  const s = String(raw ?? '').trim();
  if (!s) return null;
  if (s.toUpperCase() === 'Z') return 0;
  const match = /^([+-])(\d{2}):?(\d{2})$/.exec(s);
  if (!match) return null;
  const sign = match[1] === '-' ? -1 : 1;
  const hh = Number(match[2]);
  const mm = Number(match[3]);
  if (hh > 14 || mm > 59 || (hh === 14 && mm > 0)) return null;
  const total = sign * (hh * 60 + mm);
  if (total < -720 || total > 840) return null;
  return total;
}

export function formatOffsetMinutes(minutes) {
  if (minutes === null || minutes === undefined || !Number.isFinite(minutes)) return null;
  const clamped = Math.trunc(minutes);
  if (clamped < -720 || clamped > 840) return null;
  const sign = clamped < 0 ? '-' : '+';
  const abs = Math.abs(clamped);
  return `${sign}${pad2(Math.floor(abs / 60))}:${pad2(abs % 60)}`;
}

/**
 * Returns the local system UTC offset in minutes for the given wall-clock `parts` (or current time).
 */
export function localSystemOffsetMinutes(parts = null) {
  const d = parts
    ? new Date(parts.year, parts.month - 1, parts.day, parts.hour, parts.minute, parts.second)
    : new Date();
  return -d.getTimezoneOffset();
}

function daysInMonth(year, month) {
  return new Date(Date.UTC(year, month, 0)).getUTCDate();
}

/**
 * Shifts `parts` by a signed calendar/time delta. Years and months are applied first (clamping day-of-month),
 * then days/hours/minutes/seconds in exact UTC-epoch arithmetic.
 */
export function shiftDateTime(parts, delta) {
  const sign = delta.sign < 0 ? -1 : 1;
  const years = (Number(delta.years) || 0) * sign;
  const months = (Number(delta.months) || 0) * sign;
  const totalMonths = (parts.year * 12 + (parts.month - 1)) + years * 12 + months;
  const targetYear = Math.floor(totalMonths / 12);
  const targetMonth = ((totalMonths % 12) + 12) % 12 + 1;
  if (targetYear < 1000 || targetYear > 9999) return null;
  const clampedDay = Math.min(parts.day, daysInMonth(targetYear, targetMonth));
  const deltaSecs = sign * (
    (Number(delta.days) || 0) * 86400
    + (Number(delta.hours) || 0) * 3600
    + (Number(delta.minutes) || 0) * 60
    + (Number(delta.seconds) || 0)
  );
  const ms = Date.UTC(targetYear, targetMonth - 1, clampedDay, parts.hour, parts.minute, parts.second) + deltaSecs * 1000;
  const shifted = new Date(ms);
  const outYear = shifted.getUTCFullYear();
  if (outYear < 1000 || outYear > 9999) return null;
  return {
    year: outYear,
    month: shifted.getUTCMonth() + 1,
    day: shifted.getUTCDate(),
    hour: shifted.getUTCHours(),
    minute: shifted.getUTCMinutes(),
    second: shifted.getUTCSeconds(),
  };
}

/**
 * Computes the signed delta `{ sign, years: 0, months: 0, days, hours, minutes, seconds }` from `fromParts` to `toParts`.
 */
export function diffDateTime(fromParts, toParts) {
  const fromMs = Date.UTC(fromParts.year, fromParts.month - 1, fromParts.day, fromParts.hour, fromParts.minute, fromParts.second);
  const toMs = Date.UTC(toParts.year, toParts.month - 1, toParts.day, toParts.hour, toParts.minute, toParts.second);
  const diffSecs = Math.round((toMs - fromMs) / 1000);
  const sign = diffSecs < 0 ? -1 : 1;
  let rem = Math.abs(diffSecs);
  const days = Math.floor(rem / 86400);
  rem %= 86400;
  const hours = Math.floor(rem / 3600);
  rem %= 3600;
  const minutes = Math.floor(rem / 60);
  const seconds = rem % 60;
  return { sign, years: 0, months: 0, days, hours, minutes, seconds };
}

export function formatMillisAsLocalDateTime(ms) {
  if (!(ms > 0)) return null;
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return null;
  const parts = {
    year: d.getFullYear(),
    month: d.getMonth() + 1,
    day: d.getDate(),
    hour: d.getHours(),
    minute: d.getMinutes(),
    second: d.getSeconds(),
  };
  return parts.year >= 1000 ? parts : null;
}

function resolveTimezoneAction(action, targetOffset, currentOffset) {
  if (action === 'clear') return { newOffset: null, targetOffsetArg: null };
  if (action === 'set') {
    const mins = parseOffsetMinutes(targetOffset);
    const normalized = formatOffsetMinutes(mins);
    return normalized ? { newOffset: normalized, targetOffsetArg: normalized } : { error: 'invalid_offset' };
  }
  return { newOffset: currentOffset ?? null, targetOffsetArg: undefined };
}

/**
 * Computes the edit plan for all inspected photos.
 * `state`:
 * - `mode`: `'set' | 'shift' | 'from_file' | 'timezone'`
 * - Set mode: `setDate` (`YYYY-MM-DD`), `setTime` (`HH:MM` or `HH:MM:SS`), `keepExistingTime`, `incrementEnabled`, `incrementValue`, `incrementUnit`, `setTimezoneAction` (`'keep'|'set'|'clear'`), `setTimezoneOffset`
 * - Shift mode: `shiftSign` (`1|-1`), `shiftYears`, `shiftMonths`, `shiftDays`, `shiftHours`, `shiftMinutes`, `shiftSeconds`, `shiftTimezoneAction` (`'keep'|'shift'|'set'`), `shiftTimezoneOffset`
 * - From-file mode: `fileDateSource` (`'modified'|'created'`), `onlyUndated`, `fileTimezoneAction` (`'keep'|'set'|'clear'`), `fileTimezoneOffset`
 * - Timezone mode: `tzTargetAction` (`'set'|'clear'`), `tzTargetOffset`, `tzPreserveInstant`, `tzAssumedSourceOffset`
 */
export function planDateEdits(inspectedPhotos, state) {
  const rows = [];
  let error = null;

  const baseSetParts = state.mode === 'set'
    ? parseLocalDateTime(`${state.setDate || ''} ${state.setTime || '00:00:00'}`)
    : null;
  if (state.mode === 'set' && !baseSetParts) {
    error = 'invalid_date';
  }

  const incrementStepSeconds = state.mode === 'set' && state.incrementEnabled
    ? Math.max(0, Math.trunc(Number(state.incrementValue) || 0))
      * (state.incrementUnit === 'hours' ? 3600 : state.incrementUnit === 'minutes' ? 60 : 1)
    : 0;

  let shiftDelta = null;
  if (state.mode === 'shift') {
    const fields = ['shiftYears', 'shiftMonths', 'shiftDays', 'shiftHours', 'shiftMinutes', 'shiftSeconds'];
    const invalid = fields.some(k => Number(state[k] || 0) < 0 || !Number.isFinite(Number(state[k] || 0)));
    if (invalid) {
      error = 'invalid_shift';
    } else {
      shiftDelta = {
        sign: state.shiftSign < 0 ? -1 : 1,
        years: Math.trunc(Number(state.shiftYears) || 0),
        months: Math.trunc(Number(state.shiftMonths) || 0),
        days: Math.trunc(Number(state.shiftDays) || 0),
        hours: Math.trunc(Number(state.shiftHours) || 0),
        minutes: Math.trunc(Number(state.shiftMinutes) || 0),
        seconds: Math.trunc(Number(state.shiftSeconds) || 0),
      };
    }
  }

  // Validate timezone inputs up front when an explicit offset is needed.
  if (!error) {
    if (state.mode === 'set' && state.setTimezoneAction === 'set' && parseOffsetMinutes(state.setTimezoneOffset) === null) {
      error = 'invalid_offset';
    } else if (state.mode === 'shift' && state.shiftTimezoneAction === 'set' && parseOffsetMinutes(state.shiftTimezoneOffset) === null) {
      error = 'invalid_offset';
    } else if (state.mode === 'from_file' && state.fileTimezoneAction === 'set' && parseOffsetMinutes(state.fileTimezoneOffset) === null) {
      error = 'invalid_offset';
    } else if (state.mode === 'timezone') {
      if (state.tzTargetAction === 'set' && parseOffsetMinutes(state.tzTargetOffset) === null) {
        error = 'invalid_offset';
      } else if (state.tzPreserveInstant && state.tzTargetAction === 'set' && state.tzAssumedSourceOffset && state.tzAssumedSourceOffset !== 'local' && parseOffsetMinutes(state.tzAssumedSourceOffset) === null) {
        error = 'invalid_offset';
      }
    }
  }

  for (let index = 0; index < inspectedPhotos.length; index++) {
    const photo = inspectedPhotos[index];
    const currentParts = parseLocalDateTime(photo.date_taken);
    const currentDate = currentParts ? formatLocalDateTime(currentParts) : '';
    const currentOffset = photo.date_offset ?? null;
    const baseRow = {
      photo_id: photo.photo_id,
      path: photo.path,
      filename: photo.filename,
      currentDate,
      currentOffset,
      newDate: currentDate,
      newOffset: currentOffset,
      targetOffsetArg: undefined,
      writeTarget: photo.write_target,
      sidecarKey: photo.sidecar_key ?? null,
      status: 'unchanged',
      videoFromMtime: false,
    };

    if (error) {
      rows.push(baseRow);
      continue;
    }

    if (state.mode === 'set') {
      let targetParts = { ...baseSetParts };
      const keptExistingTime = Boolean(state.keepExistingTime && currentParts);
      if (keptExistingTime) {
        targetParts.hour = currentParts.hour;
        targetParts.minute = currentParts.minute;
        targetParts.second = currentParts.second;
      }
      // When keeping existing time, both the set time and the increment only apply to undated photos.
      if (!keptExistingTime && incrementStepSeconds > 0 && index > 0) {
        targetParts = shiftDateTime(targetParts, { sign: 1, seconds: index * incrementStepSeconds });
      }
      if (!targetParts) {
        error = 'invalid_date';
        rows.push(baseRow);
        continue;
      }
      const tz = resolveTimezoneAction(state.setTimezoneAction, state.setTimezoneOffset, currentOffset);
      const newDate = formatLocalDateTime(targetParts);
      const changed = newDate !== currentDate || (tz.targetOffsetArg !== undefined && tz.newOffset !== currentOffset) || (photo.is_video && !photo.video_has_xmp_date);
      rows.push({
        ...baseRow,
        newDate,
        newOffset: tz.newOffset,
        targetOffsetArg: tz.targetOffsetArg,
        status: changed ? 'changed' : 'unchanged',
      });
    } else if (state.mode === 'shift') {
      if (!currentParts) {
        rows.push({ ...baseRow, status: 'skipped_no_date' });
        continue;
      }
      const shifted = shiftDateTime(currentParts, shiftDelta);
      if (!shifted) {
        error = 'invalid_date';
        rows.push(baseRow);
        continue;
      }
      const newDate = formatLocalDateTime(shifted);
      let newOffset = currentOffset;
      let targetOffsetArg = undefined;
      if (state.shiftTimezoneAction === 'set') {
        const normalized = formatOffsetMinutes(parseOffsetMinutes(state.shiftTimezoneOffset));
        newOffset = normalized;
        targetOffsetArg = normalized;
      } else if (state.shiftTimezoneAction === 'shift' && currentOffset) {
        const curMins = parseOffsetMinutes(currentOffset);
        const deltaMins = shiftDelta.sign * (shiftDelta.hours * 60 + shiftDelta.minutes);
        const shiftedOffset = curMins !== null ? formatOffsetMinutes(curMins + deltaMins) : null;
        if (shiftedOffset) {
          newOffset = shiftedOffset;
          targetOffsetArg = shiftedOffset;
        }
      }
      const videoFromMtime = Boolean(photo.is_video && !photo.video_has_xmp_date);
      const changed = newDate !== currentDate || (targetOffsetArg !== undefined && newOffset !== currentOffset);
      rows.push({
        ...baseRow,
        newDate,
        newOffset,
        targetOffsetArg,
        videoFromMtime,
        status: changed ? 'changed' : 'unchanged',
      });
    } else if (state.mode === 'from_file') {
      if (state.onlyUndated && currentParts) {
        rows.push({ ...baseRow, status: 'skipped_has_date' });
        continue;
      }
      const ms = state.fileDateSource === 'created' && photo.file_created_ms > 0
        ? photo.file_created_ms
        : photo.file_modified_ms;
      const fileParts = formatMillisAsLocalDateTime(ms);
      if (!fileParts) {
        rows.push({ ...baseRow, status: 'skipped_no_date' });
        continue;
      }
      const tz = resolveTimezoneAction(state.fileTimezoneAction, state.fileTimezoneOffset, currentOffset);
      const newDate = formatLocalDateTime(fileParts);
      const changed = newDate !== currentDate || (tz.targetOffsetArg !== undefined && tz.newOffset !== currentOffset) || (photo.is_video && !photo.video_has_xmp_date);
      rows.push({
        ...baseRow,
        newDate,
        newOffset: tz.newOffset,
        targetOffsetArg: tz.targetOffsetArg,
        status: changed ? 'changed' : 'unchanged',
      });
    } else if (state.mode === 'timezone') {
      if (!currentParts) {
        rows.push({ ...baseRow, status: 'skipped_no_date' });
        continue;
      }
      if (state.tzTargetAction === 'clear') {
        const changed = currentOffset !== null;
        rows.push({
          ...baseRow,
          newDate: currentDate,
          newOffset: null,
          targetOffsetArg: null,
          status: changed ? 'changed' : 'unchanged',
        });
      } else {
        const targetMins = parseOffsetMinutes(state.tzTargetOffset);
        const targetStr = formatOffsetMinutes(targetMins);
        let targetParts = currentParts;
        if (state.tzPreserveInstant) {
          const sourceMins = parseOffsetMinutes(currentOffset)
            ?? (state.tzAssumedSourceOffset && state.tzAssumedSourceOffset !== 'local'
              ? parseOffsetMinutes(state.tzAssumedSourceOffset)
              : localSystemOffsetMinutes(currentParts));
          const deltaMins = targetMins - sourceMins;
          targetParts = shiftDateTime(currentParts, { sign: deltaMins < 0 ? -1 : 1, minutes: Math.abs(deltaMins) });
          if (!targetParts) {
            error = 'invalid_date';
            rows.push(baseRow);
            continue;
          }
        }
        const newDate = formatLocalDateTime(targetParts);
        const changed = newDate !== currentDate || targetStr !== currentOffset;
        rows.push({
          ...baseRow,
          newDate,
          newOffset: targetStr,
          targetOffsetArg: targetStr,
          status: changed ? 'changed' : 'unchanged',
        });
      }
    }
  }

  // Detect shared-sidecar conflicts when two files targeting the same `photo.xmp` end up with different dates/offsets.
  const bySidecar = new Map();
  for (const row of rows) {
    if (row.status === 'changed' && row.sidecarKey) {
      let list = bySidecar.get(row.sidecarKey);
      if (!list) {
        list = [];
        bySidecar.set(row.sidecarKey, list);
      }
      list.push(row);
    }
  }
  let sharedSidecarGroups = 0;
  for (const group of bySidecar.values()) {
    if (group.length <= 1) continue;
    const sig0 = `${group[0].newDate}|${group[0].targetOffsetArg ?? 'keep'}`;
    const conflict = group.some(r => `${r.newDate}|${r.targetOffsetArg ?? 'keep'}` !== sig0);
    if (conflict) {
      for (const r of group) r.status = 'conflict_shared_sidecar';
    } else {
      sharedSidecarGroups += 1;
    }
  }

  const summary = {
    total: rows.length,
    changed: rows.filter(r => r.status === 'changed').length,
    unchanged: rows.filter(r => r.status === 'unchanged').length,
    skippedNoDate: rows.filter(r => r.status === 'skipped_no_date').length,
    skippedHasDate: rows.filter(r => r.status === 'skipped_has_date').length,
    conflicts: rows.filter(r => r.status === 'conflict_shared_sidecar').length,
    sharedSidecarGroups,
  };

  return { rows, summary, error };
}
