// Real Editor key handling, visible QTextLayout color and repaint cadence.
// No user files or sleeps on production paths. Baseline diagnostic uses the
// identical fixture with MYTED_LIVE_HIGHLIGHT_BASELINE=1 (no latency gate).
static int liveHighlightSmoke() {
    struct PaintProbe : QObject {
        int paints=0;
        bool eventFilter(QObject *obj,QEvent *event) override {
            if(event->type()==QEvent::Paint)++paints;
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
        const QString target="let live = 1;\n";
        const int digit=int(prefix.size()+target.indexOf('1'));
        e.setPlainText(prefix+target+suffix);
        e.show();
        QApplication::processEvents();
        QTextCursor c(e.document());c.setPosition(digit+1);
        e.setTextCursor(c);e.ensureCursorVisible();
        QApplication::processEvents();
        e.highlight->setPresented(true);
        e.highlight->viewportAt(e.cursorForPosition(QPoint(1,1)).block().position());
        e.highlight->refresh();
        e.highlight->waitForHighlight();
        QApplication::processEvents();
        const auto expected=colorAt(e,digit);
        if(!expected.isValid()||!e.highlight->revisionStyled()){
            fprintf(stderr,"LIVE_SYNTAX initial failed large=%d\n",large);
            return 201;
        }
        PaintProbe probe;e.viewport()->installEventFilter(&probe);
        const int cadence=large?45:26, count=32;
        QList<qint64> keyUs,shownUs;
        int styled=0, painted=0;
        // The repeated numeric token stays valid while its length grows;
        // every key must reach a new accepted generation. Qt alone may
        // inherit the old color, which must not satisfy this test.
        for(int i=0;i<count;++i){
            const int pos=e.textCursor().position(),oldPaint=probe.paints;
            QElapsedTimer t;t.start();
            QKeyEvent key(QEvent::KeyPress,Qt::Key_2,Qt::NoModifier,"2");
            QApplication::sendEvent(&e,&key);
            keyUs.append(t.nsecsElapsed()/1000);
            if(e.textCursor().position()!=pos+1)return 202;
            bool accepted=false,rendered=false;
            while(t.elapsed()<cadence) {
                pump();
                if(e.highlight->revisionStyled()&&colorAt(e,pos)==expected){
                    if(!accepted){shownUs.append(t.nsecsElapsed()/1000);++styled;accepted=true;}
                    if(!rendered&&probe.paints>oldPaint){++painted;rendered=true;}
                }
            }
        }
        QElapsedTimer settle;settle.start();
        while(settle.elapsed()<2500&&!e.highlight->revisionStyled())pump();
        if(!e.highlight->revisionStyled()||colorAt(e,digit+count)!=expected||
           e.toPlainText()!=prefix+QString("let live = 1")+QString(count,QChar('2'))+";\n"+suffix)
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
