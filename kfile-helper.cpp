#include <QApplication>
#include <QDBusConnection>
#include <QDBusMessage>
#include <QDir>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QPushButton>
#include <QUrl>

#include <KFileCustomDialog>
#include <KFileFilter>
#include <KFileWidget>

#include <iostream>
#include <string>

static void writeResponse(const QJsonObject &response) {
    const QByteArray data = QJsonDocument(response).toJson(QJsonDocument::Compact);
    std::cout << data.constData() << std::endl;
}

static QList<KFileFilter> parseFilters(const QJsonArray &jsonFilters) {
    QList<KFileFilter> filters;
    for (const QJsonValue &val : jsonFilters) {
        if (!val.isObject()) continue;
        const QJsonObject obj = val.toObject();
        QStringList globs, mimes;
        for (const QJsonValue &g : obj.value("globs").toArray())
            if (g.isString()) globs.append(g.toString());
        for (const QJsonValue &m : obj.value("mimes").toArray())
            if (m.isString()) mimes.append(m.toString());
        filters.append(KFileFilter(obj.value("name").toString(), globs, mimes));
    }
    return filters;
}

static QJsonObject filterToJson(const KFileFilter &filter) {
    QJsonObject res;
    res["name"] = filter.label();
    QJsonArray globs, mimes;
    for (const QString &g : filter.filePatterns()) globs.append(g);
    for (const QString &m : filter.mimePatterns()) mimes.append(m);
    res["globs"] = globs;
    res["mimes"] = mimes;
    return res;
}

static bool isSafeFileName(const QString &name) {
    return !name.isEmpty()
        && !QDir::isAbsolutePath(name)
        && !name.contains(QLatin1Char('/'))
        && name != QLatin1String(".")
        && name != QLatin1String("..");
}

static bool localizeUrl(const QUrl &url, QUrl &localUrl) {
    if (!url.isValid()) return false;
    if (url.isLocalFile()) {
        localUrl = QUrl::fromLocalFile(QFileInfo(url.toLocalFile()).absoluteFilePath());
        return localUrl.isValid() && localUrl.isLocalFile();
    }

    QDBusConnection bus = QDBusConnection::sessionBus();
    if (!bus.isConnected()) return false;

    QUrl mountUrl = url;
    QString basename;
    const QString path = url.path();
    const int lastSlash = path.lastIndexOf(QLatin1Char('/'));
    if (lastSlash >= 0 && lastSlash < path.length() - 1) {
        basename = path.mid(lastSlash + 1);
        QString parentPath = path.left(lastSlash);
        if (parentPath.isEmpty()) parentPath = QStringLiteral("/");
        mountUrl.setPath(parentPath);
    }

    QDBusMessage req = QDBusMessage::createMethodCall(
        QStringLiteral("org.kde.KIOFuse"),
        QStringLiteral("/org/kde/KIOFuse"),
        QStringLiteral("org.kde.KIOFuse.VFS"),
        QStringLiteral("mountUrl"));
    req << mountUrl.toString();

    const QDBusMessage reply = bus.call(req, QDBus::Block, 30000);
    if (reply.type() == QDBusMessage::ErrorMessage || reply.arguments().isEmpty())
        return false;

    QString localPath = reply.arguments().first().toString();
    if (localPath.isEmpty()) return false;
    if (!basename.isEmpty()) {
        if (!localPath.endsWith(QLatin1Char('/'))) localPath += QLatin1Char('/');
        localPath += basename;
    }
    localUrl = QUrl::fromLocalFile(localPath);
    return localUrl.isValid() && localUrl.isLocalFile();
}

int main(int argc, char *argv[]) {
    QApplication app(argc, argv);

    std::string line;
    if (!std::getline(std::cin, line)) return 1;

    QJsonParseError err;
    const QJsonDocument doc = QJsonDocument::fromJson(QByteArray::fromStdString(line), &err);
    if (err.error != QJsonParseError::NoError || !doc.isObject()) return 1;

    const QJsonObject req = doc.object();
    const QString op = req.value("operation").toString();

    KFileCustomDialog dialog;
    KFileWidget *fw = dialog.fileWidget();
    if (!fw) return 1;

    const QString title = req.value("title").toString();
    if (!title.isEmpty()) dialog.setWindowTitle(title);

    const QString acceptLabel = req.value("accept_label").toString();
    if (!acceptLabel.isEmpty() && fw->okButton()) fw->okButton()->setText(acceptLabel);

    if (op == "save_files" || op == "directory") {
        fw->setMode(KFile::Directory | KFile::ExistingOnly);
        fw->setOperationMode(KFileWidget::Other);
    } else if (op == "save") {
        fw->setMode(KFile::File);
        fw->setOperationMode(KFileWidget::Saving);
    } else if (op == "open") {
        const bool multi = req.value("multiple").toBool(false);
        fw->setMode((multi ? KFile::Files : KFile::File) | KFile::ExistingOnly);
        fw->setOperationMode(KFileWidget::Opening);
    } else {
        return 1;
    }

    const QString directory = req.value("directory").toString();
    if (!directory.isEmpty()) {
        const QUrl dirUrl = QUrl::fromUserInput(directory);
        if (dirUrl.isValid()) fw->setUrl(dirUrl);
    }

    if (op == "save") {
        const QString rawName = req.value("current_name").toString();
        if (!rawName.isEmpty()) {
            const QString safeName = isSafeFileName(rawName) ? rawName : QFileInfo(rawName).fileName();
            if (!safeName.isEmpty()) {
                QUrl base = !directory.isEmpty()
                    ? QUrl::fromUserInput(directory)
                    : QUrl::fromLocalFile(QDir::homePath());
                if (base.isValid()) {
                    QString p = base.path();
                    if (!p.endsWith(QLatin1Char('/'))) p += QLatin1Char('/');
                    p += safeName;
                    base.setPath(p);
                    fw->setSelectedUrl(base);
                }
            }
        }
        fw->setConfirmOverwrite(true);
    }

    QList<KFileFilter> filters;
    if (req.value("filters").isArray()) filters = parseFilters(req.value("filters").toArray());
    if (!filters.isEmpty()) {
        int idx = 0;
        const QString wanted = req.value("current_filter").toString();
        if (!wanted.isEmpty()) {
            for (int i = 0; i < filters.size(); ++i) {
                if (filters[i].label() == wanted) { idx = i; break; }
            }
        }
        fw->setFilters(filters, filters[idx]);
    }

    if (dialog.exec() != QDialog::Accepted) {
        QJsonObject res;
        res["accepted"] = false;
        writeResponse(res);
        return 0;
    }

    if (op == "save_files") {
        const QList<QUrl> sel = fw->selectedUrls();
        if (sel.size() != 1) return 1;
        QUrl localDir;
        if (!localizeUrl(sel.first(), localDir) || !localDir.isLocalFile()) return 1;

        QJsonArray uris;
        const QDir dir(localDir.toLocalFile());
        for (const QJsonValue &v : req.value("files").toArray()) {
            const QString name = v.toString();
            if (!isSafeFileName(name)) return 1;
            uris.append(QUrl::fromLocalFile(QFileInfo(dir.filePath(name)).absoluteFilePath()).toString(QUrl::FullyEncoded));
        }
        QJsonObject res;
        res["accepted"] = true;
        res["uris"] = uris;
        writeResponse(res);
        return 0;
    }

    const QList<QUrl> urls = fw->selectedUrls();
    if (urls.isEmpty()) return 1;

    QJsonArray uris;
    for (const QUrl &u : urls) {
        QUrl local;
        if (!localizeUrl(u, local)) return 1;
        uris.append(local.toString(QUrl::FullyEncoded));
    }
    if (op == "save" && uris.size() != 1) return 1;

    QJsonObject res;
    res["accepted"] = true;
    res["uris"] = uris;
    if (!filters.isEmpty()) res["current_filter"] = filterToJson(fw->currentFilter());
    writeResponse(res);
    return 0;
}
