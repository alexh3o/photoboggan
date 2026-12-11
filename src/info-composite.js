// Pure single-pass summary of a multi-photo selection for the Info tab ("Selection (N)" mode).
// Zero IPC calls and zero tooltip frequency maps: everything is derived from the already-loaded `Photo` objects.

const MAX_INFO_KEYWORDS = 60;

// Tracks whether all items share one non-empty string, are all empty, or differ (short-circuits once multiple).
function createTextTracker() {
  return {
    multiple: false,
    hasValue: false,
    hasEmpty: false,
    first: '',
    add(value) {
      if (this.multiple) return;
      if (!value) {
        this.hasEmpty = true;
        if (this.hasValue) this.multiple = true;
        return;
      }
      if (!this.hasValue) {
        this.hasValue = true;
        this.first = value;
        if (this.hasEmpty) this.multiple = true;
      } else if (value !== this.first) {
        this.multiple = true;
      }
    },
    result(t) {
      if (this.multiple) return { text: t('Multiple values'), multiple: true };
      if (this.hasValue) return { text: this.first, multiple: false };
      return { text: '-', multiple: false };
    },
  };
}

// Tracks numeric min/max along with the raw string at each bound so single-value formatting matches single-photo mode.
function createRangeTracker() {
  return {
    count: 0,
    min: Infinity,
    max: -Infinity,
    minRaw: '',
    maxRaw: '',
    add(value, raw) {
      if (value === null || !Number.isFinite(value)) return;
      this.count++;
      if (value < this.min) {
        this.min = value;
        this.minRaw = raw;
      }
      if (value > this.max) {
        this.max = value;
        this.maxRaw = raw;
      }
    },
  };
}

const formatNum = value => String(Math.round(value * 10) / 10);

/**
 * Summarizes `selectedPhotos` in one pass for the composite Info panel view.
 */
export function summarizeSelection(selectedPhotos, deps) {
  const {
    includeFolder,
    folderOf,
    cameraLabel,
    shotValues,
    isVideoPath,
    formatAperture,
    formatShutterSpeed,
    formatBytes,
    decodeHtmlEntities,
    t,
    tp,
    getLanguage,
  } = deps;

  const total = selectedPhotos.length;
  let videoCount = 0;
  let totalBytes = 0;

  let firstFolder = '';
  let folderInitialized = false;
  let folderMultiple = false;

  let minDate = '';
  let maxDate = '';
  let datedCount = 0;
  let missingDateCount = 0;

  let dimCount = 0;
  let dimMissing = 0;
  let firstW = 0;
  let firstH = 0;
  let dimMultiple = false;
  let minPixels = Infinity;
  let maxPixels = 0;

  const cameraTracker = createTextTracker();
  const lensTracker = createTextTracker();
  const focalRawTracker = createTextTracker();
  const titleTracker = createTextTracker();
  const captionTracker = createTextTracker();
  const authorTracker = createTextTracker();

  const focalRange = createRangeTracker();
  const apertureRange = createRangeTracker();
  const shutterRange = createRangeTracker();
  const isoRange = createRangeTracker();

  const keywordCounts = new Map();
  let flashUsedCount = 0;

  for (const photo of selectedPhotos) {
    const isVideo = isVideoPath(photo.path);
    if (isVideo) videoCount++;

    if (photo.file_size > 0) totalBytes += photo.file_size;

    if (includeFolder && !folderMultiple) {
      const folder = folderOf(photo.path);
      if (!folderInitialized) {
        firstFolder = folder;
        folderInitialized = true;
      } else if (folder !== firstFolder) {
        folderMultiple = true;
      }
    }

    const dateTaken = (photo.date_taken || '').trim();
    if (dateTaken) {
      datedCount++;
      if (!minDate || dateTaken < minDate) minDate = dateTaken;
      if (!maxDate || dateTaken > maxDate) maxDate = dateTaken;
    } else {
      missingDateCount++;
    }

    if (!isVideo) {
      const w = photo.width > 0 ? photo.width : (photo.measuredWidth || 0);
      const h = photo.height > 0 ? photo.height : (photo.measuredHeight || 0);
      if (w > 0 && h > 0) {
        const pixels = w * h;
        dimCount++;
        if (dimCount === 1) {
          firstW = w;
          firstH = h;
        } else if (w !== firstW || h !== firstH) {
          dimMultiple = true;
        }
        if (pixels < minPixels) minPixels = pixels;
        if (pixels > maxPixels) maxPixels = pixels;
      } else {
        dimMissing++;
      }
    }

    cameraTracker.add(cameraLabel(photo) || '');
    lensTracker.add((photo.lens_model || '').trim());
    focalRawTracker.add(String(photo.focal_length || '').trim());

    const shot = shotValues(photo);
    focalRange.add(shot.focal, String(photo.focal_length || '').trim());
    apertureRange.add(shot.aperture, photo.aperture);
    shutterRange.add(shot.shutter, photo.shutter_speed);
    isoRange.add(shot.iso, photo.iso);
    if (photo.flash === true) flashUsedCount++;

    titleTracker.add(photo.title || '');
    captionTracker.add(photo.caption || '');
    authorTracker.add((photo.author || '').trim());

    if (photo.keywords) {
      const seen = new Set();
      for (const raw of photo.keywords.split(', ')) {
        const word = raw.trim();
        if (!word || seen.has(word)) continue;
        seen.add(word);
        keywordCounts.set(word, (keywordCounts.get(word) || 0) + 1);
      }
    }
  }

  const language = getLanguage();
  const formattedTotal = total.toLocaleString(language);
  const fileText = videoCount === 0
    ? tp('{count} photo', total, { count: formattedTotal })
    : videoCount === total
      ? tp('{count} video', total, { count: formattedTotal })
      : tp('{count} file', total, { count: formattedTotal });

  let folder;
  if (!includeFolder) {
    folder = { kind: 'hidden' };
  } else if (!folderMultiple && firstFolder) {
    folder = {
      kind: 'single',
      path: firstFolder,
      name: firstFolder.split(/[\\/]/).filter(Boolean).pop() || '',
    };
  } else {
    folder = { kind: 'multiple', text: t('Multiple folders') };
  }

  let dateText = '-';
  if (datedCount > 0) {
    let base;
    if (minDate === maxDate) {
      base = minDate;
    } else if (minDate.slice(0, 10) === maxDate.slice(0, 10) && minDate.length >= 16 && maxDate.length >= 16) {
      base = `${minDate.slice(0, 10)} ${minDate.slice(11, 16)} – ${maxDate.slice(11, 16)}`;
    } else {
      base = `${minDate.slice(0, 10)} – ${maxDate.slice(0, 10)}`;
    }
    dateText = missingDateCount > 0
      ? `${base} (${tp('{count} without date', missingDateCount, { count: missingDateCount.toLocaleString(language) })})`
      : base;
  }

  let dimensions;
  if (dimCount === 0) {
    dimensions = { text: '-', multiple: false };
  } else if (!dimMultiple && dimMissing === 0 && videoCount === 0) {
    dimensions = { text: `${firstW} x ${firstH} (${(minPixels / 1_000_000).toFixed(1)} MP)`, multiple: false };
  } else {
    const minMp = (minPixels / 1_000_000).toFixed(1);
    const maxMp = (maxPixels / 1_000_000).toFixed(1);
    dimensions = minMp !== maxMp
      ? { text: `${minMp} – ${maxMp} MP`, multiple: false }
      : { text: `${t('Multiple values')} (${minMp} MP)`, multiple: true };
  }

  const sizeText = totalBytes >= 1024 ** 3
    ? `${new Intl.NumberFormat(language, { maximumFractionDigits: 2 }).format(totalBytes / 1024 ** 3)} ${t('GB unit')}`
    : formatBytes(totalBytes);

  let focal = '-';
  let focalMultiple = false;
  if (focalRange.count > 0) {
    focalMultiple = focalRange.min !== focalRange.max;
    focal = !focalMultiple
      ? focalRange.minRaw
      : `${formatNum(focalRange.min)} – ${formatNum(focalRange.max)} mm`;
  } else {
    const focalRaw = focalRawTracker.result(t);
    focal = focalRaw.text;
    focalMultiple = focalRaw.multiple;
  }

  const apertureMultiple = apertureRange.count > 0 && apertureRange.min !== apertureRange.max;
  const aperture = apertureRange.count === 0
    ? '-'
    : !apertureMultiple
      ? formatAperture(apertureRange.minRaw)
      : `f/${formatNum(apertureRange.min)} – f/${formatNum(apertureRange.max)}`;

  const shutterMultiple = shutterRange.count > 0 && shutterRange.min !== shutterRange.max;
  const shutter = shutterRange.count === 0
    ? '-'
    : !shutterMultiple
      ? formatShutterSpeed(shutterRange.minRaw)
      : `${formatShutterSpeed(shutterRange.minRaw).replace(/\s*s$/, '')} – ${formatShutterSpeed(shutterRange.maxRaw)}`;

  const iso = isoRange.count === 0
    ? '-'
    : isoRange.min === isoRange.max
      ? `ISO ${isoRange.min}`
      : `ISO ${isoRange.min} – ${isoRange.max}`;

  const flash = flashUsedCount === 0
    ? ''
    : flashUsedCount === total
      ? t('Flash')
      : `${t('Flash')} (${flashUsedCount}/${total})`;

  const commonKeywords = [];
  const partialKeywords = [];
  for (const [word, count] of keywordCounts) {
    if (count === total) commonKeywords.push(word);
    else partialKeywords.push({ word, count });
  }
  commonKeywords.sort((a, b) => a.localeCompare(b));
  partialKeywords.sort((a, b) => b.count - a.count || a.word.localeCompare(b.word));

  const totalKeywords = commonKeywords.length + partialKeywords.length;
  const shownCommon = commonKeywords.slice(0, MAX_INFO_KEYWORDS);
  const remaining = MAX_INFO_KEYWORDS - shownCommon.length;
  const shownPartial = remaining > 0 ? partialKeywords.slice(0, remaining) : [];
  const overflow = Math.max(0, totalKeywords - shownCommon.length - shownPartial.length);

  const title = titleTracker.result(t);
  const captionRaw = captionTracker.result(t);
  const caption = !captionRaw.multiple && captionRaw.text !== '-'
    ? { text: decodeHtmlEntities(captionRaw.text) || '-', multiple: false }
    : captionRaw;

  return {
    fileText,
    folder,
    dateText,
    dimensions,
    sizeText,
    camera: cameraTracker.result(t),
    lens: lensTracker.result(t),
    focal,
    aperture,
    shutter,
    iso,
    flash,
    keywords: { common: shownCommon, partial: shownPartial, overflow },
    title,
    caption,
    author: authorTracker.result(t),
  };
}
