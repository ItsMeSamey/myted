// Real Editor key handling, visible QTextLayout color and repaint cadence.
// No user files or sleeps on production paths. Baseline diagnostic uses the
// identical fixture with MYTED_LIVE_HIGHLIGHT_BASELINE=1 (no latency gate).
static int liveHighlightSmoke() {
    struct PaintProbe : QObject {
        int matchingPaints=0;
        std::function<bool()> expected;
        bool eventFilter(QObject *obj,QEvent *event) override {
            // Observe the new accepted generation and changed visible
            // foreground at the start of a real viewport paint. A paint
            // from the key event before the syntax result cannot count.
            if(event->type()==QEvent::Paint&&expected&&expected())++matchingPaints;
            return QObject::eventFilter(obj,event);
        }
    };
    auto colorAt=[](Editor &e,int pos){
        auto block=e.document()->findBlock(pos);
        if(!block.isValid()||!block.layout())return QColor();
        const int offset=pos-block.position();
        for(const auto &f:block.layout()->formats())
            if(f.start<=offset&&offset<f.start+f.length&&f.format.hasProperty(QTextFormat::ForegroundBrush))
                return f.format.foreground().color();
        return QColor();
    };
    auto pump=[]{
        QApplication::processEvents(QEventLoop::AllEvents,2);
        QThread::usleep(1000);
    };
    const bool compareOnly=qEnvironmentVariableIsSet("MYTED_LIVE_HIGHLIGHT_BASELINE");
    for(bool large:{false,true}){
        Editor e;
        e.resize(900,480);
        e.setLineWrapMode(QPlainTextEdit::NoWrap);
        e.highlight->overrideLanguage="Rust";
        const QString line="let value = 123; // unicode 😀\n";
        const QString prefix=line.repeated(large?30000:24);
        const QString suffix=line.repeated(large?30000:24);
        const QString target="let live = 1 / 2;\n";
        const int digit=int(prefix.size()+target.indexOf('2'));
        const int slash=int(prefix.size()+target.indexOf('/')+1);
        const int comment=int(prefix.size()-line.size()+line.indexOf("unicode"));
        e.setPlainText(prefix+target+suffix);
        e.show();
        QApplication::processEvents();
        QTextCursor c(e.document());c.setPosition(slash);
        e.setTextCursor(c);e.ensureCursorVisible();
        QApplication::processEvents();
        e.highlight->setPresented(true);
        e.highlight->viewportAt(e.cursorForPosition(QPoint(1,1)).block().position());
        e.highlight->refresh();
        e.highlight->waitForHighlight();
        QApplication::processEvents();
        const auto expected=colorAt(e,digit),commentColor=colorAt(e,comment);
        if(!expected.isValid()||!commentColor.isValid()||expected==commentColor||
           !e.highlight->revisionStyled()){
            fprintf(stderr,"LIVE_SYNTAX initial failed large=%d\n",large);
            return 201;
        }
        PaintProbe probe;e.viewport()->installEventFilter(&probe);
        const int cadence=large?45:26, count=32;
        QList<qint64> keyUs,shownUs;
        int styled=0, painted=0;
        // A single Slash key changes the existing numeric token "2"
        // into a line comment; Backspace turns it into a number again.
        // Unlike extending an already-colored number, each keystroke
        // requires a new and observably different syntax foreground.
        for(int i=0;i<count;++i){
            const bool insert=(i%2)==0;
            const int pos=e.textCursor().position();
            const int changedDigit=digit+(insert?1:0);
            const QColor wanted=insert?commentColor:expected;
            const int oldPaint=probe.matchingPaints;
            probe.expected=[&,changedDigit,wanted]{
                return e.highlight->revisionStyled()&&colorAt(e,changedDigit)==wanted;
            };
            QElapsedTimer t;t.start();
            QKeyEvent key(QEvent::KeyPress,insert?Qt::Key_Slash:Qt::Key_Backspace,
                          Qt::NoModifier,insert?QString("/"):QString());
            QApplication::sendEvent(&e,&key);
            keyUs.append(t.nsecsElapsed()/1000);
            if(e.textCursor().position()!=pos+(insert?1:-1))return 202;
            bool accepted=false,rendered=false;
            while(t.elapsed()<cadence) {
                pump();
                if(probe.expected()&&!accepted){
                    shownUs.append(t.nsecsElapsed()/1000);++styled;accepted=true;
                }
                if(probe.matchingPaints>oldPaint&&!rendered){++painted;rendered=true;}
            }
            probe.expected={};
        }
        QElapsedTimer settle;settle.start();
        while(settle.elapsed()<2500&&
              (!e.highlight->revisionStyled()||colorAt(e,digit)!=expected))pump();
        if(!e.highlight->revisionStyled()||colorAt(e,digit)!=expected||
           e.toPlainText()!=prefix+target+suffix)
            return 203;
        std::sort(keyUs.begin(),keyUs.end());
        std::sort(shownUs.begin(),shownUs.end());
        const auto p95=shownUs.isEmpty()?qint64(-1):shownUs[(shownUs.size()-1)*95/100];
        fprintf(stderr,"LIVE_SYNTAX large=%d units=%d cadence_ms=%d keys=%d accepted=%d painted=%d key_p50_us=%lld key_p95_us=%lld style_p95_us=%lld\n",
            large,e.document()->characterCount()-1,cadence,count,styled,painted,
            (long long)keyUs[count/2],(long long)keyUs[count*95/100],(long long)p95);
        // Gate completion during the burst, not just final settled color.
        // A few missed cadence deadlines are tolerated on loaded CI;
        // benchmark reports the actual count and latency distribution.
        if(!compareOnly&&(styled<count*3/4||painted<count*3/4))return 204;
        if(large){
            // Test logical range tracking after (not before) the cadence
            // gate, so the timed burst retains its original warm-up and
            // per-keystroke acceptance threshold.
            const auto original=e.highlight->ordinarySnapshotBounds();
            auto tailText=[&](QPair<int,int> bounds){
                QTextCursor tail(e.document());
                tail.setPosition(qMax(bounds.first,bounds.second-64));
                tail.setPosition(bounds.second,QTextCursor::KeepAnchor);
                return tail.selectedText();
            };
            if(original.first<0||original.second-original.first>32768||original.second<=digit)return 215;
            const auto originalTail=tailText(original);
            QKeyEvent logicalInsert(QEvent::KeyPress,Qt::Key_Slash,Qt::NoModifier,"/");
            QApplication::sendEvent(&e,&logicalInsert);
            e.highlight->waitForHighlight();
            const auto shifted=e.highlight->ordinarySnapshotBounds();
            if(shifted.first!=original.first||shifted.second!=original.second+1||
               shifted.second-shifted.first>32768||tailText(shifted)!=originalTail)return 216;
            QKeyEvent logicalDelete(QEvent::KeyPress,Qt::Key_Backspace,Qt::NoModifier);
            QApplication::sendEvent(&e,&logicalDelete);
            e.highlight->waitForHighlight();
            const auto restored=e.highlight->ordinarySnapshotBounds();
            if(restored!=original||tailText(restored)!=originalTail||
               !e.highlight->revisionStyled()||colorAt(e,digit)!=expected)return 217;
            if(!Highlight::verifyOrdinaryWindowBoundary())return 218;
            {
                // Actual native scrollbar anchor at 16K after an 8K
                // block-start snap. The next long row starts at the anchor,
                // so blindly aligning the tail there would omit the viewport.
                Editor boundary;boundary.resize(420,90);
                boundary.setLineWrapMode(QPlainTextEdit::NoWrap);
                boundary.highlight->path="geometry.log";
                boundary.setPlainText(QString(8192,'a')+'\n'+QString(8190,'b')+'\n'+
                    QString(16000,'c')+'\n'+QString(16000,'d')+'\n'+QString(16000,'e')+
                    QStringLiteral("\nshort row").repeated(1000));
                boundary.show();QApplication::processEvents();
                boundary.highlight->setPresented(true);
                QTextCursor active(boundary.document());active.setPosition(16384);
                boundary.setTextCursor(active);boundary.ensureCursorVisible();
                boundary.verticalScrollBar()->setValue(2);
                QApplication::processEvents();QApplication::processEvents();
                const int anchor=boundary.highlightViewportStart();
                if(anchor!=16384)return 219;
                boundary.highlight->waitForHighlight();
                auto bounds=boundary.highlight->ordinarySnapshotBounds();
                if(bounds.first!=0||bounds.second<=anchor+8192||
                   bounds.second-bounds.first>32768)return 220;
                boundary.highlight->viewportAt(anchor);
                if(!boundary.highlight->revisionStyled()||boundary.highlight->visualTimerActive())return 221;
                QTextCursor remove(boundary.document());remove.setPosition(20000);
                remove.setPosition(25000,QTextCursor::KeepAnchor);remove.removeSelectedText();
                boundary.highlight->waitForHighlight();
                bounds=boundary.highlight->ordinarySnapshotBounds();
                if(boundary.highlightViewportStart()!=anchor||bounds.first!=0||
                   bounds.second<=anchor+8192||bounds.second-bounds.first>32768)return 222;
                boundary.highlight->viewportAt(anchor);
                if(!boundary.highlight->revisionStyled()||boundary.highlight->visualTimerActive())return 223;
            }
            fprintf(stderr,"LIVE_SYNTAX_LOGICAL_END PASS stable trailing bytes on insert/delete, bounded UTF16 and native interior margin\n");
            // Jump outside the previous context while an edit is queued.
            // The new viewport must receive its own current capture ranges.
            const auto far=e.document()->findBlockByNumber(54000);
            if(!far.isValid())return 211;
            QTextCursor tail(far);
            const int farDigit=far.position()+far.text().indexOf("123");
            tail.setPosition(farDigit+3);e.setTextCursor(tail);e.ensureCursorVisible();
            QApplication::processEvents();
            QKeyEvent key(QEvent::KeyPress,Qt::Key_4,Qt::NoModifier,"4");
            QApplication::sendEvent(&e,&key);
            e.highlight->waitForHighlight();
            QApplication::processEvents();
            if(!e.highlight->revisionStyled()||colorAt(e,farDigit+3)!=expected)return 212;
        }
        e.viewport()->removeEventFilter(&probe);
        e.highlight->setPresented(false);
        if(e.highlight->visualTimerActive())return 205;
    }
    // Compare every foreground range with a fresh complete parse after
    // multiline and supplementary-character edits. Retain an earlier
    // unchanged block and make sure hidden edits do not schedule work.
    Editor incremental,fresh;
    for(auto *e:{&incremental,&fresh}){
        e->resize(500,250);e->show();
        e->highlight->overrideLanguage="Rust";
        e->highlight->setPresented(true);
    }
    incremental.setPlainText("let before = 9;\nlet first = \"😀\";\nlet other = 2;\nlet after = 3;\n");
    incremental.highlight->refresh();incremental.highlight->waitForHighlight();
    auto before=incremental.document()->firstBlock().layout()->formats();
    auto block=incremental.document()->findBlockByNumber(1);
    QTextCursor edit(block);edit.insertText("/* ");
    incremental.highlight->waitForHighlight();
    if(incremental.document()->firstBlock().layout()->formats()!=before)return 206;
    incremental.highlight->setPresented(false);
    if(incremental.document()->firstBlock().layout()->formats()!=before)return 211;
    edit=QTextCursor(incremental.document()->findBlockByNumber(2));
    edit.movePosition(QTextCursor::EndOfBlock);
    edit.insertText(" */ \u00a0😀");
    if(incremental.highlight->visualTimerActive())return 207;
    incremental.highlight->setPresented(true);
    incremental.highlight->waitForHighlight();
    fresh.setPlainText(incremental.document()->toRawText().replace(QChar::ParagraphSeparator,'\n'));
    fresh.highlight->refresh();fresh.highlight->waitForHighlight();
    auto a=incremental.document()->firstBlock(),b=fresh.document()->firstBlock();
    while(a.isValid()&&b.isValid()){
        if(a.layout()->formats()!=b.layout()->formats())return 208;
        a=a.next();b=b.next();
    }
    if(a.isValid()||b.isValid())return 209;

    // Start a new syntax job then retire the real Editor before it returns.
    // A different editor must never receive or reuse the stale ranges.
    auto old=std::make_unique<Editor>();
    old->show();old->highlight->overrideLanguage="Rust";
    old->setPlainText(QString("let a = 1; // sample\n").repeated(2200));
    old->highlight->setPresented(true);old->highlight->refresh();
    QApplication::processEvents();old->retire();old.reset();
    Editor replacement;
    replacement.show();replacement.highlight->setPresented(true);
    replacement.highlight->overrideLanguage="Plain Text";
    replacement.setPlainText("not syntax 😀\n");
    replacement.highlight->refresh();replacement.highlight->waitForHighlight();
    if(replacement.highlight->language!="Plain Text"||
       !replacement.document()->firstBlock().layout()->formats().isEmpty())return 210;
    fprintf(stderr,"LIVE_SYNTAX multiline parity, hidden and retired owner PASS\n");
    return 0;
}
