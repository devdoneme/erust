import { Tag } from 'antd';
import { get } from './api';

/** Work the server does in the background. */
export interface Operation {
    id: number; kind: 'import' | 'export' | 'index' | 'products'; entity: string; label: string; username: string; check_only: boolean;
    status: 'running' | 'done' | 'failed'; total: number; created: number; updated: number; errors: string[]; started_at: number; finished_at?: number;
}

export const ENTITIES: Record<string, string> = {
    products: 'Sản phẩm', customers: 'Khách hàng', stock: 'Tồn kho', tax_rates: 'Thuế suất', table_rates: 'Bảng phí vận chuyển',
};
export const INDEXES: Record<string, string> = {
    rule_prices: 'Giá theo khuyến mãi', search_words: 'Từ khóa sản phẩm', meilisearch: 'Meilisearch', opensearch: 'OpenSearch',
};
const KINDS = { import: 'Nhập', export: 'Xuất', index: 'Lập chỉ mục', products: 'Đổi trạng thái sản phẩm' };

export const named = (o: Operation) => (o.kind === 'products' ? KINDS.products : `${KINDS[o.kind]}: ${ENTITIES[o.entity] ?? INDEXES[o.entity] ?? o.entity}`);
export const State = ({ of }: { of: Operation['status'] }) =>
    ({ running: <Tag color="processing">Đang chạy</Tag>, done: <Tag color="green">Xong</Tag>, failed: <Tag color="red">Lỗi</Tag> })[of];

/** Waits until it is over. */
export async function finished(id: number): Promise<Operation> {
    for (let wait = 200; ; wait = Math.min(wait * 1.5, 3000)) {
        const now = await get<Operation>(`v1/admin/system/operations/${id}`);
        if (now.status !== 'running') return now;
        await new Promise((r) => setTimeout(r, wait));
    }
}

const SAID: [RegExp, string][] = [
    [/^Line (\d+): /, 'Dòng $1: '], [/a new product needs a name and a price/, 'sản phẩm mới cần có tên và giá'], [/unknown product_type/, 'loại sản phẩm (product_type) không đúng'],
    [/the product type cannot be changed/, 'không đổi được loại của sản phẩm đã có'], [/product_online must be 1 or 0/, 'product_online phải là 1 hoặc 0'],
    [/a SKU of at most 64 bytes is required/, 'cần SKU, tối đa 64 ký tự'], [/(\d+) columns instead of (\d+)/, 'có $1 cột, đúng ra là $2'], [/^(Dòng \d+: )?(.+) is repeated/, '$1$2 bị lặp lại'],
    [/invalid (\S+)$/, '$1 không hợp lệ'], [/(\S+) is missing/, 'thiếu $1'], [/there is no such customer group/, 'không có nhóm khách này'], [/another customer has this telephone/, 'số điện thoại đã thuộc khách khác'],
    [/a new customer needs a firstname and a lastname/, 'khách mới cần có firstname và lastname'], [/there is no simple product (.+)/, 'không có sản phẩm đơn $1'],
    [/there is no stock location (.*)/, 'không có kho $1'], [/More of (.+) is set aside for orders\./, 'số đang giữ cho đơn hàng của $1 lớn hơn số này'],
    [/^A record with the same unique value already exists\.$/, 'Đã có mục dùng mã hoặc địa chỉ này.'], [/^This code is already in use\.$/, 'Mã này đã có.'],
    [/^Paths must be local, without a leading slash\.$/, 'Địa chỉ phải nằm trong cửa hàng, chỉ dùng chữ không dấu, số và - . _ ~ / ?'], [/^The rewrite would redirect to itself\.$/, 'Chuyển hướng này sẽ quay vòng về chính nó.'],
    [/^It is a default store view\. Choose another one first\.$/, 'Đây là giao diện mặc định. Hãy chọn giao diện khác làm mặc định trước.'],
    [/^It has orders, carts, customers, tills or messages\. Disable it instead\.$/, 'Đã có đơn, giỏ hàng, khách, quầy hoặc tin nhắn ở đây nên không xóa được. Hãy tắt nó.'],
    [/^It is its website's default group\. Choose another one first\.$/, 'Đây là nhóm mặc định. Hãy chọn nhóm khác làm mặc định trước.'],
    [/^The default group needs an active store view first\.$/, 'Nhóm mặc định cần có một giao diện đang mở trước.'], [/^The default group must be one of this website\.$/, 'Website cần có nhóm mặc định trước.'],
    [/^The rate for (\w+) is out of range\.$/, 'Tỷ giá $1 quá lớn hoặc quá nhỏ.'], [/^Currencies are two different codes.*$/, 'Mã tiền phải khác tiền gốc, như USD.'],
    [/there is no picture (.+)/, 'chưa tải lên ảnh $1'], [/a picture can have at most 10 MB/, 'ảnh lớn hơn 10 MB'], [/pictures must be JPEG, PNG, WebP or GIF/, 'ảnh phải là JPEG, PNG, WebP hoặc GIF'],
    [/unknown country/, 'mã nước không đúng'], [/unknown state/, 'mã bang không đúng'], [/the states of this country are not known, use postcodes/, 'nước này không chia thuế theo bang, hãy dùng mã bưu chính'],
    [/the postcode must be like 90210, 902\* or 90001-90099/, 'mã bưu chính phải có dạng 90210, 902* hoặc 90001-90099'], [/Range From and Range To must be numbers.*/, 'Range From và Range To phải là số, số nhỏ trước'],
    [/^There is already a rate for this place\./, 'Nơi này đã có thuế suất.'], [/^T(ax|able) rate: /, ''], [/the postcode must be like 70000 or 70\*/, 'mã bưu chính phải có dạng 70000 hoặc 70*'],
    [/shipping prices are not by state, use postcodes/, 'phí giao không chia theo bang, hãy dùng mã bưu chính'], [/the order subtotal and the shipping price must be amounts/, 'tiền hàng và phí giao phải là số tiền'],
    [/^Price rules use this group: (.+)\.$/, 'Khuyến mãi đang dùng nhóm này: $1. Hãy sửa khuyến mãi trước.'], [/^Customer Group already exists\.$/, 'Đã có nhóm tên này.'],
    [/the rate must be a number from 0 to 100/, 'thuế suất phải từ 0 đến 100'], [/^Unknown column: (.+)\./, 'Cột không dùng được: $1.'], [/^The file is empty\./, 'File trống.'],
    [/^The file needs one (.+) column and no column twice\./, 'File phải có đúng một cột $1 và không có cột nào lặp lại.'],
    [/Interrupted: the server was stopped\./, 'Bị ngắt vì máy chủ dừng.'], [/^The same work is still running\..*/, 'Việc này đang chạy. Hãy đợi xong rồi thử lại.'],
    [/No such file or directory.*/, 'chưa có file này trong thư mục storage/exchange'], [/^The file is not saved as UTF-8\./, 'File phải lưu bằng mã UTF-8.'], [/^The file is larger than 64 MB\./, 'File lớn hơn 64 MB.'],
    [/^The file name must be.*/, 'Tên file chỉ gồm chữ không dấu, số, - hoặc _ và kết thúc bằng .csv.'],
];
export const inVietnamese = (error: string) => SAID.reduce((s, [from, to]) => s.replace(from, to), error);
