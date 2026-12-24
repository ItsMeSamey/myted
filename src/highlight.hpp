#pragma once
#include "qt_bridge.hpp"
#include <functional>
#include <atomic>
#include <array>
#include <utility>
#include <vector>
class Highlight : public QObject {
    struct Span {
        int start, length;
        QColor color;
    };
    std::shared_ptr<void> cache{syntax_cache_new(), syntax_cache_free};
    struct Result {
        QString language;
        QList<Span> spans;
        bool valid = false;
    };
    struct Delta { int pos, removed; QString inserted; };
    // Mutable only by the one worker, never borrowed by the UI or another
    // worker. Small-document edits transfer just their inserted text.
    struct Source { QString text; };
    std::shared_ptr<Source> mirror=std::make_shared<Source>();
    std::shared_ptr<std::atomic_bool> cancel;
    std::vector<Delta> edits;
    int mirroredUnits=0, queuedUnits=0;
    bool mirrorValid=false;
    void forgetMirror(){mirrorValid=false;edits.clear();queuedUnits=0;}
    void cancelJob(){if(cancel)cancel->store(true,std::memory_order_relaxed);forgetMirror();}
    // Only call after the worker has finished; no live parser is borrowed.
    // Keep accepted spans and painted QTextLayout formats for instant return,
    // but release both source copies and all per-tab parser working memory.
    void releaseHiddenCache(){
        mirror->text.clear();forgetMirror();syntax_cache_release_hidden(cache.get());
    }
    QPointer<QTextDocument> doc;
    QPlainTextEdit *editor;
    QTextDocument *document() const { return doc; }
    QList<Span> spans;
    QTimer timer, formatting;
    QFutureWatcher<Result> worker;
    quint64 generation = 0, running = 0, formatGeneration = 0;
    QByteArray runningSource, languageSource;
    bool languageSourceValid=false;
    std::function<QPair<int,int>()> paintRange;
    bool pending = false;
    bool presented=true, deferredRefresh=false, deferredSlice=false;
    // One queued dispatch per event turn. While a job owns the cache,
    // its completion schedules exactly the newest generation. Do not
    // cancel a normal warm edit on every key or rapid typing starves.
    void queueRefresh(){
        if(!presented){deferredRefresh=true;return;}
        if(!pending&&!timer.isActive())timer.start(0);
    }
    void invalidate(){
        ++generation;formatting.stop();deferredSlice=false;
        remainingCount=0;
        queueRefresh();
    }
    int requestedStart = 0, runningStart = 0, coveredStart = -1, coveredEnd = -1;
    int nextBlock = 0;
    std::array<QPair<int,int>,2> remaining{};
    int remainingCount=0, sliceEnd=-1;
    void beginFormatting(){
        remainingCount=0;sliceEnd=coveredEnd;nextBlock=coveredStart;
        if(!doc||!presented||coveredEnd<=coveredStart)return;
        // Finish the visible blocks first, then leading/trailing context.
        // Boundaries are whole Qt blocks, not arbitrary UTF-16 cuts.
        auto visible=paintRange?paintRange():QPair<int,int>{0,doc->characterCount()};
        if(visible.second<=coveredStart||visible.first>=coveredEnd)return;
        auto first=doc->findBlock(qMax(coveredStart,visible.first));
        auto last=doc->findBlock(qMin(coveredEnd-1,visible.second-1));
        if(!first.isValid()||!last.isValid())return;
        const int begin=qMax(coveredStart,first.position());
        const int end=qMin(coveredEnd,last.position()+last.length());
        if(begin>=end)return;
        if(coveredStart<begin)remaining[remainingCount++]={coveredStart,begin};
        if(end<coveredEnd)remaining[remainingCount++]={end,coveredEnd};
        nextBlock=begin;sliceEnd=end;
    }
    bool advanceFormatting(){
        if(remainingCount==0){nextBlock=coveredEnd;sliceEnd=-1;return false;}
        const auto range=remaining[0];
        if(--remainingCount)remaining[0]=remaining[1];
        nextBlock=range.first;sliceEnd=range.second;return true;
    }
    bool windowed() const { return doc->characterCount() > 65536 || doc->blockCount() > 2048; }
    bool formatSlice() {
        if (!doc || pending || formatGeneration != generation)
            return false;
        if(!presented){deferredSlice=true;return false;}
        deferredSlice=false;
        bool repaint = false, rangeKnown = false;
        QPair<int,int> visible;
        QElapsedTimer budget;
        budget.start();
        const int limit=sliceEnd<0?coveredEnd:sliceEnd;
        auto block = doc->findBlock(nextBlock);
        while (block.isValid() && block.position() < limit) {
            const int start = block.position(), end = start + block.length() - 1;
            const auto first = std::lower_bound(spans.begin(), spans.end(), start,
                                       [](const auto &span, int pos) { return span.start + span.length <= pos; });
            auto *layout=block.layout();
            // Most overlapping syntax windows produce identical foreground
            // ranges. Compare directly before constructing replacement formats.
            bool same=true;qsizetype j=0;const auto old=layout?layout->formats():QList<QTextLayout::FormatRange>{};
            for(auto it=first;it!=spans.end()&&it->start<end;++it){int lo=qMax(start,it->start),hi=qMin(end,it->start+it->length);if(hi<=lo)continue;
                if(j>=old.size()){same=false;break;}
                const auto &f=old[j++];const auto brush=f.format.foreground();
                if(f.start!=lo-start||f.length!=hi-lo||f.format.propertyCount()!=1||!f.format.hasProperty(QTextFormat::ForegroundBrush)||brush.style()!=Qt::SolidPattern||brush.color()!=it->color||!brush.transform().isIdentity()){same=false;break;}
            }
            if(layout&&(!same||j!=old.size())) {
                QList<QTextLayout::FormatRange> formats;
                for(auto it=first;it!=spans.end()&&it->start<end;++it){int lo=qMax(start,it->start),hi=qMin(end,it->start+it->length);if(hi>lo){QTextCharFormat f;f.setForeground(it->color);formats.append({lo-start,hi-lo,f});}}
                // These formats affect only foreground color, not geometry.
                // Lazily determine the visible block interval only on change.
                if (!repaint && block.isVisible()) {
                    if (!rangeKnown) {
                        visible = paintRange ? paintRange() : QPair<int,int>{0, doc->characterCount()};
                        rangeKnown = true;
                    }
                    repaint = visible.first < visible.second
                        && start < visible.second && start + block.length() > visible.first;
                }
                layout->setFormats(formats);
            }
            block = block.next();
            if (block.isValid() && block.position() < limit && budget.nsecsElapsed() > 1500000) {
                nextBlock = block.position();
                formatting.start(1);
                break;
            }
        }
        if(!formatting.isActive()){
            // A visible slice never waits behind the context. Yield before
            // processing the remaining blocks, even if there is spare budget.
            if(advanceFormatting())formatting.start(1);
        }
        if (repaint) editor->viewport()->update();
        return repaint;
    }

public:
    bool visualWorkPending()const{return deferredRefresh||deferredSlice||timer.isActive()||formatting.isActive();}
    bool visualTimerActive()const{return timer.isActive()||formatting.isActive();}
    // Native fixture observes accepted generation, not merely a timer or
    // Qt's inherited color on a newly inserted character.
    bool revisionStyled()const{return !pending&&formatGeneration==generation;}
    bool viewportWindowed()const{return doc&&windowed();}
    void setPresented(bool show){
        if(presented==show)return;
        presented=show;
        if(!presented){
            deferredRefresh|=timer.isActive()||pending;deferredSlice|=formatting.isActive();
            timer.stop();formatting.stop();
            if(pending)cancelJob();
            else releaseHiddenCache();
            return;
        }
        if(deferredRefresh)queueRefresh();
        else if(deferredSlice){beginFormatting();formatSlice();}
    }
    void setPaintRange(std::function<QPair<int,int>()> query) { paintRange=std::move(query); }
    QString path, overrideLanguage, language = "Plain Text";

    bool dark = true;
    Highlight(QPlainTextEdit *e) : QObject(e), doc(e->document()), editor(e) {
        formatting.setSingleShot(true);
        connect(&formatting, &QTimer::timeout, this, [this] { formatSlice(); });
        timer.setSingleShot(true);
        connect(&timer, &QTimer::timeout, this, [this] { dispatch(); });
        watchDocument(doc);
        connect(&worker, &QFutureWatcher<Result>::finished, this, [this] {
            pending = false;
            auto result=worker.result();
            cancel.reset();
            if(!presented)releaseHiddenCache();
            if (result.valid && running == generation && doc) {
                language = std::move(result.language);
                languageSource = runningSource;languageSourceValid=true;
                spans = std::move(result.spans);
                formatGeneration = generation;
                beginFormatting();
                formatSlice();
            } else if(doc)queueRefresh();
        });
        queueRefresh();
    }
    ~Highlight() override { cancelJob(); }
    void setDocument(QTextDocument *d) {
        if (doc)
            disconnect(doc, nullptr, this, nullptr);
        ++generation;
        cancelJob();timer.stop();formatting.stop();
        remainingCount=0;sliceEnd=-1;
        doc = d;
        requestedStart = 0;
        coveredStart = coveredEnd = -1;
        languageSource.clear();languageSourceValid=false;
        deferredRefresh=deferredSlice=false;
        spans.clear();
    }
    void retire() {
        setDocument(nullptr);
        timer.stop();deferredRefresh=deferredSlice=false;
    }
    void watchDocument(QTextDocument *d) {
        const QPointer<QTextDocument> owner(d);
        connect(d, &QTextDocument::contentsChange, this, [this,owner](int pos, int removed, int added) {
            if(!owner||doc!=owner)return;
            if (removed || added) {
                // A small document can be updated with its exact UTF-16
                // splice. QTextDocument sometimes includes its final sentinel
                // in bulk changes; reject those and resnapshot safely.
                const int units=doc->characterCount()-1;
                if(mirrorValid&&!windowed()&&pos>=0&&removed>=0&&added>=0
                   &&pos<=mirroredUnits&&removed<=mirroredUnits-pos
                   &&pos<=units&&added<=units-pos
                   &&qint64(mirroredUnits)-removed+added==units
                   &&edits.size()<64&&added<=16384-queuedUnits){
                    QTextCursor cursor(doc);
                    cursor.setPosition(pos);
                    cursor.setPosition(pos+added,QTextCursor::KeepAnchor);
                    auto inserted=cursor.selectedText().replace(QChar::ParagraphSeparator,'\n')
                        .replace(QChar::LineSeparator,'\n').replace(QChar(0x00a0),' ');
                    if(inserted.size()==added){
                        edits.push_back({pos,removed,std::move(inserted)});
                        queuedUnits+=added;mirroredUnits=units;
                    }else forgetMirror();
                }else forgetMirror();
                // Keep untouched QTextLayout formats in place. Qt adjusts
                // invalidated blocks; only an accepted result can replace
                // foreground ranges, and identical layouts are not repainted.
                if(pos<requestedStart)
                    requestedStart=int(qBound(qint64(0),qMax(qint64(pos),qint64(requestedStart)+added-removed),qint64(units)));
                coveredStart=coveredEnd=-1;
                invalidate();
            }
        });
    }
    void viewportAt(int position) {
        if (!document() || !windowed())
            return;
        if (generation == running && position >= coveredStart &&
            (position < coveredEnd - 8192 || coveredEnd == doc->characterCount() - 1))
            return;
        if (position >= requestedStart && qint64(position) < qint64(requestedStart)+16384 && (timer.isActive()||deferredRefresh||pending))
            return;
        requestedStart = qMax(0, position - 8192);
        cancelJob();
        invalidate();
    }
    void refresh() {
        if(!document())return;
        cancelJob();
        invalidate();
    }
private:
    void dispatch() {
        if(!document()||pending)return;
        if(!presented){deferredRefresh=true;return;}
        deferredRefresh=deferredSlice=false;
        formatting.stop();
        remainingCount=0;sliceEnd=-1;
        auto source = (overrideLanguage.isEmpty() ? path : "syntax:" + overrideLanguage).toUtf8();
        runningSource=source;
        bool theme = dark;
        QString text;
        std::vector<Delta> changes;
        runningStart = 0;
        int length=0;
        const bool ranged=windowed();
        const bool delta=!ranged&&mirrorValid;
        if(ranged){
            forgetMirror();
            auto block = document()->findBlock(qBound(0, requestedStart, document()->characterCount() - 1));
            runningStart = block.position();
            // Use a bounded window with leading context, even for very long lines.
            if (requestedStart - runningStart > 8192)
                runningStart = qMin(requestedStart, document()->characterCount() - 1);
            QTextCursor c(document());
            c.setPosition(runningStart);
            c.setPosition(int(qMin<qint64>(document()->characterCount() - 1, qint64(runningStart) + 32768)),
                          QTextCursor::KeepAnchor);
            text = c.selectedText().replace(QChar::ParagraphSeparator, '\n');
            if (!text.isEmpty() && text.front().isLowSurrogate()) {
                text.remove(0, 1);
                ++runningStart;
            }
            if (!text.isEmpty() && text.back().isHighSurrogate())
                text.chop(1);
            length=text.size();
        }else{
            length=doc->characterCount()-1;
            if(delta)changes.swap(edits);
            else text=document()->toPlainText();
            mirrorValid=true;mirroredUnits=length;queuedUnits=0;
        }
        coveredStart = runningStart;
        coveredEnd = runningStart + length;
        // A distant slice may reuse syntax detected for this same source,
        // not for a previous Save As path or cleared manual language.
        if (runningStart > 0 && overrideLanguage.isEmpty() && language != "Plain Text" && languageSourceValid && source==languageSource)
            source = ("syntax:" + language).toUtf8();

        running = generation;
        pending = true;
        cancel=std::make_shared<std::atomic_bool>(false);
        worker.setFuture(QtConcurrent::run([source, text=std::move(text), changes=std::move(changes), delta, theme, cache=cache, mirror=mirror, token=cancel, start=runningStart]() mutable {
            // Even a cancelled job consumes its exact source changes.
            // New snapshots are always queued after explicit invalidation.
            if(!delta)mirror->text=std::move(text);
            else for(const auto &change:changes)
                mirror->text.replace(change.pos,change.removed,change.inserted);
            auto cancelled=[](const void *p){return static_cast<const std::atomic_bool*>(p)->load(std::memory_order_relaxed);};
            Result result;
            if(cancelled(token.get()))return result;
            auto receive=[](void *out,const char *language, const SyntaxSpan *spans,size_t count){
                auto *r=static_cast<Result*>(out);r->valid=true;r->language=QString::fromUtf8(language);
                r->spans.reserve(qsizetype(count));
                for(size_t i=0;i<count;++i)r->spans.append({int(spans[i].start),int(spans[i].length),QColor::fromRgb(int((spans[i].rgb>>16)&255),int((spans[i].rgb>>8)&255),int(spans[i].rgb&255))});
            };
            syntax_batch_utf16(cache.get(),source.constData(),mirror->text.utf16(),size_t(mirror->text.size()),theme,token.get(),cancelled,&result,receive);
            if(result.valid)for(auto &span:result.spans)span.start+=start;
            return result;
        }));
    }
public:
    bool verifyForegroundRepaintGating() {
        timer.stop(); formatting.stop();
        if (pending) { worker.waitForFinished(); QApplication::processEvents(); }
        timer.stop(); formatting.stop();
        if (!doc || pending) return false;
        const auto first=doc->firstBlock(), far=doc->findBlockByNumber(200);
        if(!first.isValid()||!far.isValid())return false;
        auto apply=[&](QTextBlock block,QColor color){
            ++generation;running=formatGeneration=generation;nextBlock=coveredStart=block.position();
            coveredEnd=block.position()+block.length();remainingCount=0;sliceEnd=-1;spans.clear();
            if(color.isValid())spans.append({block.position(),1,color});
            return formatSlice();
        };
        if(!apply(first,QColor(222,33,111)) || apply(first,QColor(222,33,111))) return false;
        if(!apply(first,QColor()) || !first.layout()->formats().isEmpty()) return false;
        if(apply(far,QColor(11,222,52)) || far.layout()->formats().isEmpty()) return false;
        if(apply(far,QColor()) || !far.layout()->formats().isEmpty()) return false;
        QTextCursor cursor(far);editor->setTextCursor(cursor);editor->ensureCursorVisible();
        if(!apply(far,QColor(31,42,231)))return false;
        // A launched newer worker must never reapply stale accepted spans.
        ++generation;running=generation;
        if(formatSlice())return false;
        editor->hide();setPresented(false);
        const auto hiddenFormats=far.layout()->formats();
        if(apply(far,QColor(66,42,199))||far.layout()->formats()!=hiddenFormats||visualTimerActive())return false;
        setPresented(true);
        if(far.layout()->formats()==hiddenFormats)return false;
        return true;
    }
    void waitForHighlight() {
        QScopedValueRollback<bool> present(presented,true);
        if(deferredRefresh){timer.stop();dispatch();}
        else if(deferredSlice)formatSlice();
        for (int i = 0; i < 12; ++i) {
            if (pending) {
                worker.waitForFinished();
                QApplication::processEvents();
            }
            if (!pending && formatGeneration == generation) {
                while (formatting.isActive()) {
                    formatting.stop();
                    formatSlice();
                }
                if(!deferredRefresh&&!timer.isActive())return;
            }
            timer.stop();
            dispatch();
        }
    }
};
