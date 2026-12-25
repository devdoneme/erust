import { useState } from 'react';
import { PageContainer, ProCard } from '@ant-design/pro-components';
import { DownloadOutlined, UploadOutlined } from '@ant-design/icons';
import { Alert, App, Button, List, Select, Space, Typography, Upload } from 'antd';
import { Link } from 'react-router-dom';
import { ACL, may, message as text, upload } from '../../api';
import { ENTITIES, finished, inVietnamese, type Operation } from '../../operations';

const NEEDS: Record<string, string | undefined> = { customers: ACL.customers, stock: ACL.stock, tax_rates: ACL.tax };
export const allowed = Object.keys(ENTITIES).filter((e) => !NEEDS[e] || may(NEEDS[e]));
export const exported = (entity: string) => `/admin/api/v1/admin/system/export/${entity}`;

const COLUMNS: Record<string, { all: string; note: string }> = {
    products: { all: 'sku, product_type, name, price, qty, product_online', note: 'Tìm theo sku. Sản phẩm mới cần name và price. product_online: 1 là đang bán, 0 là tắt.' },
    customers: { all: 'email, firstname, lastname, telephone, group', note: 'Tìm theo email. Khách mới chưa có mật khẩu, họ tự đặt bằng “Quên mật khẩu”.' },
    stock: { all: 'sku, location, qty, safety_stock', note: 'Tìm theo sku và mã kho. qty là số thực có trong kho, được ghi lại như một lần kiểm kho.' },
    tax_rates: { all: 'Code, Country, State, Zip/Post Code, Rate, Zip/Post is Range, Range From, Range To', note: 'Đúng mẫu của Magento. State là mã bang (CA), * là mọi nơi. Mã bưu chính có thể là 90210, 902* hoặc một dải số.' },
};

export function Import() {
    const { message } = App.useApp();
    const [entity, setEntity] = useState('products');
    const [file, setFile] = useState<File>();
    const [busy, setBusy] = useState<'check' | 'import'>();
    const [result, setResult] = useState<Operation>();
    const run = async (check: boolean) => {
        if (!file) return;
        setBusy(check ? 'check' : 'import');
        setResult(undefined);
        try {
            setResult(await finished(await upload<number>('v1/admin/system/import', { entity, file: file.name, check: check ? 1 : 0 }, await file.text())));
        } catch (e) {
            message.error(inVietnamese(text(e)));
        }
        setBusy(undefined);
    };
    const good = result?.status === 'done';
    return (
        <PageContainer title="Nhập dữ liệu" extra={may(ACL.history, ACL.import, ACL.bulk) && <Link to="/system/data/history">Lịch sử nhập</Link>}>
            <ProCard style={{ maxWidth: 760 }}>
                <Space orientation="vertical" size="middle" style={{ width: '100%' }}>
                    <Space wrap>
                        <Select value={entity} style={{ width: 200 }} aria-label="Loại dữ liệu" options={allowed.map((value) => ({ value, label: ENTITIES[value] }))}
                            onChange={(v) => { setEntity(v); setResult(undefined); }} />
                        <Upload accept=".csv" maxCount={1} beforeUpload={(f) => { setFile(f); setResult(undefined); return false; }} onRemove={() => setFile(undefined)}
                            fileList={file ? [{ uid: '1', name: file.name }] : []}>
                            <Button icon={<UploadOutlined />}>Chọn file CSV</Button>
                        </Upload>
                    </Space>
                    <Typography.Text type="secondary">
                        Các cột: <Typography.Text code>{COLUMNS[entity].all}</Typography.Text><br />
                        {COLUMNS[entity].note} Cột nào không có hoặc để trống thì giữ giá trị cũ.
                    </Typography.Text>
                    <Space>
                        <Button disabled={!file || !!busy} loading={busy === 'check'} onClick={() => run(true)}>Kiểm tra file</Button>
                        <Button type="primary" disabled={!file || !!busy} loading={busy === 'import'} onClick={() => run(false)}>Nhập</Button>
                    </Space>
                    {result && (
                        <Alert type={good ? 'success' : 'error'} showIcon
                            title={good ? (result.check_only ? 'File không có lỗi, chưa lưu gì' : 'Đã nhập xong') : 'File có lỗi, chưa lưu gì'}
                            description={good ? `${result.total} dòng: ${result.created} ${result.check_only ? 'sẽ thêm mới' : 'thêm mới'}, ${result.updated} ${result.check_only ? 'sẽ cập nhật' : 'cập nhật'}.`
                                : <List size="small" dataSource={result.errors} renderItem={(e) => <List.Item>{inVietnamese(e)}</List.Item>} style={{ maxHeight: 320, overflow: 'auto' }} />} />
                    )}
                </Space>
            </ProCard>
        </PageContainer>
    );
}

export function Export() {
    return (
        <PageContainer title="Xuất dữ liệu">
            <ProCard style={{ maxWidth: 760 }}>
                <List dataSource={allowed} renderItem={(entity) => (
                    <List.Item actions={[<Button key="get" icon={<DownloadOutlined />} href={exported(entity)}>Tải CSV</Button>]}>
                        <List.Item.Meta title={ENTITIES[entity]} description={COLUMNS[entity].all} />
                    </List.Item>
                )} />
                <Typography.Text type="secondary">File xuất ra có thể sửa rồi nhập lại.</Typography.Text>
            </ProCard>
        </PageContainer>
    );
}
